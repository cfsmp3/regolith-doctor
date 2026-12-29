//! APT-012 through APT-015: priorities and availability from local apt files.

use std::collections::{BTreeMap, BTreeSet};

use doctor_core::apt_candidate::{Catalog, Policy, Reason, lists_dir};
use doctor_core::apt_conf::{self, Assignment};
use doctor_core::apt_pin::{DefaultRelease, Pin};
use doctor_core::apt_preferences::{self, Preferences, Record};
use doctor_core::fix::{Edit, FileEdit, Proposal, Repair};
use doctor_core::{
    CheckError, CheckId, Context, Evidence, Finding, FixClass, Severity, dpkg, sources,
};

use super::{
    DowngradePin, InvalidPreference, PreferredOtherArchive, SESSIONS, System, UnofferedBuild,
    is_regolith_uri,
};
use crate::{data, pkg};

const SWITCH: &str = "/etc/apt/preferences.d/regolith-switch.pref";
const DEFAULT: &[&str] = &["APT", "Default-Release"];

fn finding(
    id: CheckId,
    severity: Severity,
    message: impl Into<String>,
    evidence: Evidence,
) -> Finding {
    Finding::new(id, severity, message)
        .with_sessions(SESSIONS)
        .with_evidence(evidence)
}

fn record_evidence(record: &Record) -> Evidence {
    Evidence::file(&record.path).at_line(record.line)
}

fn setting_evidence(setting: &Assignment) -> Evidence {
    Evidence::file(&setting.path).at_line(setting.line)
}

fn installed(cx: &Context) -> Result<Vec<dpkg::Package>, CheckError> {
    Ok(dpkg::read_status(&cx.fs)?.unwrap_or_default())
}

struct Settings {
    preferences: Preferences,
    pins: Vec<Pin>,
    config: apt_conf::AptConfig,
}

impl Settings {
    fn read(cx: &Context) -> Result<Self, CheckError> {
        let preferences = apt_preferences::read(&cx.fs)?;
        let pins = preferences.records.iter().map(Pin::new).collect();
        let config = apt_conf::read(&cx.fs)?;
        Ok(Self {
            preferences,
            pins,
            config,
        })
    }

    fn default(&self) -> Option<&Assignment> {
        self.config.get(DEFAULT)
    }

    fn catalog(&self, cx: &Context, installed: &[dpkg::Package]) -> Result<Catalog, CheckError> {
        let entries = sources::read_live(&cx.fs)?;
        Ok(Catalog::read(
            &cx.fs,
            &entries,
            dpkg::native_architecture(installed),
            &lists_dir(&self.config),
        )?)
    }
}

fn bad_default(default: &DefaultRelease, catalog: &Catalog) -> bool {
    let mut releases = catalog
        .repositories
        .iter()
        .filter_map(|repo| repo.release.as_ref())
        .peekable();
    releases.peek().is_some() && !default.valid(releases)
}

fn with_policy<T: Default>(
    cx: &Context,
    interested: impl FnOnce(&Settings) -> bool,
    run: impl FnOnce(&Settings, &Catalog, &Policy<'_>, &[dpkg::Package]) -> T,
) -> Result<T, CheckError> {
    let settings = Settings::read(cx)?;
    if !settings.preferences.rejected.is_empty() || !interested(&settings) {
        return Ok(T::default());
    }
    let installed = installed(cx)?;
    let mut catalog = settings.catalog(cx, &installed)?;
    let default = settings
        .default()
        .map(|setting| DefaultRelease::new(&setting.value));
    if default
        .as_ref()
        .is_some_and(|default| bad_default(default, &catalog))
    {
        return Ok(T::default());
    }
    catalog.read_versions(&cx.fs, &installed)?;
    let policy = Policy::new(
        &catalog,
        default.as_ref(),
        &settings.preferences.records,
        &settings.pins,
    );
    Ok(run(&settings, &catalog, &policy, &installed))
}

pub(super) fn redirected(cx: &Context) -> Result<Vec<Finding>, CheckError> {
    with_policy(
        cx,
        |settings| !settings.pins.is_empty() || settings.default().is_some(),
        |settings, catalog, policy, _| {
            let baseline = Policy::new(catalog, None, &[], &[]);
            let regolith: Vec<_> = catalog
                .repositories
                .iter()
                .map(|repo| is_regolith_uri(&repo.uri))
                .collect();
            catalog
                .packages
                .iter()
                .filter_map(|(name, versions)| {
                    let (old, unpinned) = baseline.candidate(name, versions)?;
                    let (new, rank) = policy.candidate(name, versions)?;
                    if rank.priority >= 1000
                        || !old.repositories(catalog).any(|i| regolith[i])
                        || new.repositories(catalog).any(|i| regolith[i])
                    {
                        return None;
                    }
                    let archive = &catalog.repositories[new.repositories(catalog).next()?];
                    let old_rank = policy.rank(name, old);
                    let (kind, evidence) = match (rank.reason, old_rank.reason) {
                        (Reason::Specific(index), _) | (_, Reason::Specific(index)) => (
                            "package-pin",
                            record_evidence(&settings.preferences.records[index]),
                        ),
                        (Reason::DefaultRelease, _) => {
                            ("default-release", setting_evidence(settings.default()?))
                        }
                        _ => {
                            let index = if old_rank.priority < unpinned.priority {
                                old_rank.record().or_else(|| rank.record())?
                            } else {
                                rank.record().or_else(|| old_rank.record())?
                            };
                            (
                                "pin-lower",
                                record_evidence(&settings.preferences.records[index]),
                            )
                        }
                    };
                    Some(finding(
                        PreferredOtherArchive::ID,
                        Severity::Warning,
                        format!(
                            "An apt preference selects {name} {} from {} {} over Regolith's {}",
                            new.text, archive.uri, archive.suite, old.text
                        ),
                        evidence.with_note(format!(
                            "{kind} {name} {} {} {} {}",
                            new.text, archive.uri, archive.suite, old.text
                        )),
                    ))
                })
                .collect()
        },
    )
}

pub(super) fn downgrades(cx: &Context) -> Result<Vec<Finding>, CheckError> {
    Ok(super::findings(downgrade_fixes(cx)?))
}

pub(super) fn downgrade_fixes(cx: &Context) -> Result<Vec<Proposal>, CheckError> {
    with_policy(
        cx,
        |settings| {
            settings
                .preferences
                .records
                .iter()
                .any(|r| r.priority.number() >= 1000)
        },
        |settings, catalog, policy, installed| {
            let mut moves: BTreeMap<usize, BTreeMap<&str, (&str, &str, bool)>> = BTreeMap::new();
            for package in installed.iter().filter(|package| package.is_installed()) {
                let (Some(version), Some(versions)) = (
                    package.version.as_deref(),
                    catalog.packages.get(&package.name),
                ) else {
                    continue;
                };
                let Some((candidate, rank)) = policy.candidate(&package.name, versions) else {
                    continue;
                };
                if rank.priority < 1000 || version == candidate.text {
                    continue;
                }
                let Some(index) = rank.record() else {
                    continue;
                };
                moves.entry(index).or_default().insert(
                    &package.name,
                    (version, &candidate.text, pkg::is_regolith(package)),
                );
            }
            settings
                .preferences
                .records
                .iter()
                .zip(&settings.pins)
                .enumerate()
                .filter_map(|(index, (record, pin))| {
                    if record.priority.number() < 1000 {
                        return None;
                    }
                    let mut matching = catalog
                        .indices
                        .iter()
                        .filter(|entry| {
                            let archive = catalog.archive(entry);
                            archive.release.is_some() && pin.matches_archive(archive)
                        })
                        .peekable();
                    let matched = matching.peek().is_some();
                    let regolith = matching
                        .any(|entry| is_regolith_uri(&catalog.repositories[entry.repository].uri));
                    let affected = moves.get(&index);
                    let kind = if regolith {
                        "regolith-origin"
                    } else if matched
                        && affected.is_some_and(|affected| {
                            affected.values().any(|(_, _, regolith)| *regolith)
                        })
                    {
                        "other-origin"
                    } else {
                        return None;
                    };
                    let mut note = kind.to_owned();
                    for (name, (version, candidate, _)) in affected.into_iter().flatten() {
                        use std::fmt::Write as _;
                        let _ = write!(note, " {name} {version} {candidate}");
                    }
                    let finding = finding(
                        DowngradePin::ID,
                        Severity::Warning,
                        format!(
                            "Apt pin priority {} permits package downgrades",
                            record.priority.number()
                        ),
                        record_evidence(record).with_note(note),
                    );
                    Some(if regolith && record.path == SWITCH {
                        Proposal {
                            finding: finding.with_fix(
                                FixClass::Guided,
                                "Disable the leftover Regolith upgrade pin",
                            ),
                            repair: Repair::Edits(vec![FileEdit {
                                path: record.path.clone(),
                                edit: Edit::Move {
                                    to: format!("{SWITCH}.disabled"),
                                },
                            }]),
                        }
                    } else {
                        Proposal::manual(finding)
                    })
                })
                .collect()
        },
    )
}

pub(super) fn invalid(cx: &Context) -> Result<Vec<Finding>, CheckError> {
    let settings = Settings::read(cx)?;
    let mut findings = Vec::new();
    let add =
        |severity, message, evidence| finding(InvalidPreference::ID, severity, message, evidence);
    for rejected in &settings.preferences.rejected {
        findings.push(add(
            Severity::Error,
            "Apt rejects a preference record",
            Evidence::file(&rejected.path)
                .at_line(rejected.line)
                .with_note(format!("bad-priority {}", rejected.reason)),
        ));
    }
    for path in &settings.preferences.ignored {
        findings.push(add(
            Severity::Warning,
            "Apt ignores this preferences filename",
            Evidence::file(path).with_note("ignored-file"),
        ));
    }
    let aimed: Vec<_> = settings
        .preferences
        .records
        .iter()
        .zip(&settings.pins)
        .filter(|(_, pin)| pin.aimed_at_regolith(&data::archive().current_host))
        .collect();
    if aimed.is_empty() && settings.default().is_none() {
        return Ok(findings);
    }
    let installed = installed(cx)?;
    let mut catalog = settings.catalog(cx, &installed)?;
    if let Some(assignment) = settings
        .default()
        .filter(|assignment| bad_default(&DefaultRelease::new(&assignment.value), &catalog))
    {
        findings.push(add(
            Severity::Error,
            "Apt cannot resolve versions with this default release",
            setting_evidence(assignment)
                .with_note(format!("bad-default-release {}", assignment.value)),
        ));
    }
    if !aimed.is_empty()
        && catalog
            .repositories
            .iter()
            .any(|repo| repo.release.is_some() && is_regolith_uri(&repo.uri))
    {
        catalog.read_versions(&cx.fs, &[])?;
        for (record, pin) in aimed {
            if !catalog.covers(pin) {
                findings.push(add(
                    Severity::Warning,
                    "This Regolith pin matches no downloaded package version",
                    record_evidence(record).with_note("no-match"),
                ));
            }
        }
    }
    Ok(findings)
}

pub(super) fn unoffered(cx: &Context) -> Result<Vec<Finding>, CheckError> {
    let entries = sources::read_live(&cx.fs)?;
    if !entries
        .iter()
        .filter(|entry| entry.is_enabled() && entry.options.malformed.is_none())
        .flat_map(|entry| entry.deb_combinations())
        .any(|combo| is_regolith_uri(combo.uri))
    {
        return Ok(Vec::new());
    }
    let installed = installed(cx)?;
    let Some(native) = dpkg::native_architecture(&installed) else {
        return Ok(Vec::new());
    };
    if !installed
        .iter()
        .any(|p| p.is_installed() && pkg::is_regolith(p))
    {
        return Ok(Vec::new());
    }
    let config = apt_conf::read(&cx.fs)?;
    let mut catalog = Catalog::read(&cx.fs, &entries, Some(native), &lists_dir(&config))?;
    catalog.read_versions(&cx.fs, &[])?;
    if !catalog.complete {
        return Ok(Vec::new());
    }
    let expected = System::read(cx)?.and_then(|system| system.expected);
    let mut covered = pkg::reported_builds(&installed, expected.as_deref());
    let mut packages: Vec<_> = installed
        .iter()
        .filter(|p| p.is_installed() && pkg::is_regolith(p))
        .collect();
    packages.sort_by_key(|package| &package.name);
    let session = BTreeSet::from([
        "regolith-desktop",
        "regolith-session-common",
        "regolith-session-flashback",
        "regolith-session-sway",
    ]);
    Ok(packages
        .into_iter()
        .filter_map(|package| {
            let name = package.name.as_str();
            let version = package.version.as_deref()?;
            if catalog.offers(name) || !covered.insert(name) {
                return None;
            }
            let (severity, kind) = if session.contains(name) {
                (Severity::Warning, "session-not-offered")
            } else {
                (Severity::Info, "not-offered")
            };
            Some(finding(
                UnofferedBuild::ID,
                severity,
                format!("No enabled apt source offers the installed Regolith package {name}"),
                Evidence::file(dpkg::STATUS)
                    .at_line(package.line)
                    .with_note(format!("{kind} {name} {version}")),
            ))
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apt::testing::Tree;
    use doctor_core::apt_state::{list_path, release_paths};

    #[test]
    fn downgrade_evidence_omits_packages_without_an_eligible_version() {
        let tree = Tree::new();
        let uri = "https://archive.regolith-desktop.com/ubuntu/stable";
        tree.ubuntu("noble")
            .file(
                dpkg::STATUS,
                "Package: dpkg\nStatus: install ok installed\nArchitecture: amd64\nVersion: 1\n\nPackage: incomplete\nStatus: install ok installed\n\nPackage: held\nStatus: install ok installed\nVersion: 2\n\nPackage: panel\nStatus: install ok installed\nVersion: 2\n",
            )
            .file("/etc/apt/sources.list", format!("deb {uri} noble main\n"))
            .file(
                &release_paths(uri, "noble")[1],
                "Origin: Regolith\nSuite: noble\n",
            )
            .file(
                &list_path(uri, "noble", "main", "amd64"),
                "Package: held\nVersion: 1\n\nPackage: panel\nVersion: 1\n",
            )
            .file(
                "/etc/apt/preferences",
                "Package: held\nPin: version 2\nPin-Priority: -1\n\nPackage: held\nPin: version 1\nPin-Priority: 500\n\nPackage: *\nPin: release o=Regolith\nPin-Priority: 1000\n",
            );
        let rows = tree.run(DowngradePin);
        assert_eq!(rows.len(), 1);
        assert_eq!(
            rows[0].evidence[0].note.as_deref(),
            Some("regolith-origin panel 2 1")
        );
    }

    #[test]
    fn winner_specific_pin_and_first_offering_source_supply_the_evidence() {
        let tree = Tree::new();
        let sources = [
            (
                "https://archive.regolith-desktop.com/ubuntu/stable",
                "noble",
                "2",
                "Regolith",
            ),
            ("https://first.example", "early", "1", "Distro"),
            ("https://second.example", "late", "1", "Distro"),
        ];
        for (uri, suite, version, origin) in sources {
            tree.file(
                &release_paths(uri, suite)[1],
                format!("Suite: {suite}\nOrigin: {origin}\n"),
            )
            .file(
                &list_path(uri, suite, "main", "amd64"),
                format!("Package: panel\nVersion: {version}\n"),
            );
        }
        tree.file(dpkg::STATUS, "Package: dpkg\nStatus: install ok installed\nArchitecture: amd64\nVersion: 1\n")
            .file("/etc/apt/sources.list", format!("deb {} noble main\ndeb {} early main\n", sources[0].0, sources[1].0))
            .file("/etc/apt/sources.list.d/00later.list", format!("deb {} late main\n", sources[2].0))
            .file("/etc/apt/preferences", "Package: panel\nPin: release o=Regolith\nPin-Priority: 490\n\nPackage: panel\nPin: origin second.example\nPin-Priority: 495\n\nPackage: *\nPin: origin first.example\nPin-Priority: 480\n");
        let rows = tree.run(PreferredOtherArchive);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].evidence[0].line, Some(6));
        assert_eq!(
            rows[0].evidence[0].note.as_deref(),
            Some("package-pin panel 1 https://first.example early 2")
        );
    }
}
