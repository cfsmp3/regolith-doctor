//! PKG-012: Regolith packages that another source built, on rpm systems.
//!
//! The other rpm checks know a Regolith package by its vendor alone (see
//! [`is_regolith`]), so a Regolith package another COPR built, such as
//! the `borispf/regolith` or `x3mboy/remontoire` projects, or one built by
//! hand, passes them by unseen. This check knows Regolith's packages by
//! name instead, from `data/copr-packages.toml`, and reports each one rpm
//! records with another vendor, grouped by that vendor. dnf takes a
//! package from whichever enabled repository has the highest version, so
//! such a build stays until Regolith's is newer, and Regolith neither
//! built nor tested it.

use std::collections::BTreeMap;

use doctor_core::rpmdb::{self, RpmPackage};
use doctor_core::{CheckError, Context, Evidence, Finding, Severity, atomic, installed};

use super::super::{ForeignBuild, finding, is_rpm, of_package};
use super::is_regolith;
use crate::data::{self, RegolithName};
use crate::dnf::{self, Repository};
use crate::settings::shell_word;

/// The vendor Fedora's own builds carry.
const FEDORA_VENDOR: &str = "Fedora Project";

/// The host COPR serves repositories from, and its path prefix.
const COPR_RESULTS: &str = "https://download.copr.fedorainfracloud.org/results/";

/// Where a package comes from, by its vendor.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Source {
    /// Another COPR: `Fedora Copr - user <owner>` or `- group <group>`,
    /// with the owner as COPR writes it in paths (`@<group>` for a
    /// group).
    Copr(String),
    /// Fedora itself.
    Fedora,
    /// No vendor: built outside COPR and Fedora, by hand or with a
    /// script.
    None,
    /// Any other vendor, as written.
    Other(String),
}

impl Source {
    fn of(vendor: Option<&str>) -> Source {
        let vendor = vendor.map(str::trim).unwrap_or("");
        if vendor.is_empty() {
            return Source::None;
        }
        if vendor == FEDORA_VENDOR {
            return Source::Fedora;
        }
        if let Some(rest) = vendor.strip_prefix("Fedora Copr - ") {
            if let Some(user) = rest.strip_prefix("user ") {
                return Source::Copr(user.trim().to_owned());
            }
            if let Some(group) = rest.strip_prefix("group ") {
                let group = group.trim();
                let group = group.strip_prefix('@').unwrap_or(group);
                return Source::Copr(format!("@{group}"));
            }
        }
        Source::Other(vendor.to_owned())
    }

    /// The source in words, with the vendor rpm records.
    fn describe(&self, vendor: Option<&str>) -> String {
        match self {
            Source::Copr(owner) => format!(
                "the COPR of {owner} (vendor `{}`)",
                vendor.unwrap_or_default()
            ),
            Source::Fedora => format!("Fedora's repositories (vendor `{FEDORA_VENDOR}`)"),
            Source::None => "a build without a vendor, made outside COPR and Fedora".to_owned(),
            Source::Other(vendor) => format!("vendor `{vendor}`"),
        }
    }

    /// The note of each evidence entry: the vendor, or `no-vendor`.
    fn note(&self, vendor: Option<&str>) -> String {
        match self {
            Source::None => "no-vendor".to_owned(),
            _ => vendor.unwrap_or_default().trim().to_owned(),
        }
    }
}

/// The ids of the enabled repositories of the COPR of `owner`, by their
/// `baseurl`.
fn copr_repositories<'a>(repos: &'a [Repository], owner: &str) -> Vec<&'a str> {
    let prefix = format!("{COPR_RESULTS}{owner}/");
    repos
        .iter()
        .filter(|r| r.enabled && r.baseurl.iter().any(|url| url.starts_with(&prefix)))
        .map(|r| r.id.as_str())
        .collect()
}

/// PKG-012 on rpm systems; nothing on a dpkg system.
pub(in crate::pkg) fn run(cx: &Context) -> Result<Vec<Finding>, CheckError> {
    if !is_rpm(cx)? {
        return Ok(Vec::new());
    }
    let Some(packages) = installed::rpm_packages(&cx.fs)? else {
        return Ok(Vec::new());
    };
    let database = rpmdb::locate(&cx.fs)?.unwrap_or(rpmdb::PATHS[0]);
    let table = data::copr_packages();
    // Per kind (packages Regolith's COPR builds first) and source, the
    // packages.
    let mut groups: BTreeMap<(bool, Source), Vec<&RpmPackage>> = BTreeMap::new();
    for package in packages.iter().filter(|p| !is_regolith(p)) {
        let source = Source::of(package.vendor.as_deref());
        let built = match table.lookup(&package.name) {
            None => continue,
            Some(RegolithName::Built { fedora: true }) if source == Source::Fedora => continue,
            Some(RegolithName::Built { .. }) => true,
            Some(RegolithName::Elsewhere) => false,
        };
        groups.entry((!built, source)).or_default().push(package);
    }
    if groups.is_empty() {
        return Ok(Vec::new());
    }
    let repos = dnf::repositories(cx)?.unwrap_or_default();
    let regolith: Vec<&str> = repos
        .iter()
        .filter(|r| r.enabled && r.regolith)
        .map(|r| r.id.as_str())
        .collect();
    let atomic = atomic::is_atomic(&cx.fs)?;
    let mut findings = Vec::new();
    for ((elsewhere, source), mut group) in groups {
        let built = !elsewhere;
        group.sort_by(|a, b| a.name.cmp(&b.name));
        let vendor = group[0].vendor.as_deref();
        let names: Vec<&str> = group.iter().map(|p| p.name.as_str()).collect();
        let list = names.join(", ");
        let from = source.describe(vendor);
        let evidence: Vec<Evidence> = group
            .iter()
            .map(|p| {
                of_package(Evidence::file(database), &p.name)
                    .with_note(source.note(p.vendor.as_deref()))
            })
            .collect();
        let (verb, pronoun, builds) = if names.len() == 1 {
            ("comes", "it", "build")
        } else {
            ("come", "them", "builds")
        };

        let foreign = match &source {
            Source::Copr(owner) => copr_repositories(&repos, owner),
            _ => Vec::new(),
        };
        let switch_off: Vec<String> = foreign
            .iter()
            .map(|id| {
                format!(
                    "`sudo dnf config-manager setopt {}`",
                    shell_word(&format!("{id}.enabled=0"))
                )
            })
            .collect();
        if !built {
            let mut fix = format!(
                "Regolith has no build of {pronoun} to switch to: keep {pronoun} if you want {pronoun}, or remove {pronoun} with `sudo dnf remove {}`.",
                names.join(" ")
            );
            if !switch_off.is_empty() {
                fix.push_str(&format!(
                    " To stop updates from there, switch the repository off: {}.",
                    switch_off.join(" and ")
                ));
            }
            findings.push(finding(
                ForeignBuild::ID,
                ForeignBuild::FIX_CLASS,
                Severity::Info,
                format!(
                    "{list} {verb} from {from}: Regolith's COPR does not build {pronoun} for Fedora, so Regolith does not update {pronoun}"
                ),
                evidence,
                fix,
            ));
            continue;
        }
        let mut steps: Vec<String> = Vec::new();
        if !switch_off.is_empty() {
            steps.push(format!(
                "switch that COPR's repository off with {}",
                switch_off.join(" and ")
            ));
        }
        let from_repos = if regolith.is_empty() {
            steps.push(
                "enable Regolith's COPR with `sudo dnf copr enable @regolith/regolith-unstable`"
                    .to_owned(),
            );
            "copr:copr.fedorainfracloud.org:group_regolith:regolith-unstable".to_owned()
        } else {
            regolith.join(",")
        };
        // On Fedora Atomic rpm-ostree, not dnf, replaces the package: it
        // takes a layered package from the repositories enabled when it
        // builds a deployment. doctor_core::atomic has no counterpart for
        // distro-sync and would replace the whole advice, the repository
        // commands above included, so the last step is rpm-ostree's here;
        // the layer leaves it and the configuration commands as they are.
        steps.push(if atomic {
            "run `sudo rpm-ostree upgrade`".to_owned()
        } else {
            format!(
                "run `sudo dnf distro-sync --from-repo={} {}`, which replaces {pronoun} with Regolith's {builds}",
                shell_word(&from_repos),
                names.join(" ")
            )
        });
        let mut fix = String::from("Switch to Regolith's builds: ");
        match steps.len() {
            1 => fix.push_str(&steps[0]),
            _ => {
                let last = steps.pop().unwrap_or_default();
                fix.push_str(&steps.join(", "));
                fix.push_str(", then ");
                fix.push_str(&last);
            }
        }
        fix.push('.');
        if atomic {
            fix.push_str(&format!(
                " rpm-ostree takes a layered package from the repositories that are enabled when it builds a deployment, so the one you boot next has Regolith's {builds}."
            ));
        }
        findings.push(finding(
            ForeignBuild::ID,
            ForeignBuild::FIX_CLASS,
            Severity::Warning,
            format!(
                "{list} {verb} from {from}, not from Regolith's COPR: Regolith neither built nor tested {}, and dnf keeps taking {pronoun} from wherever the version is highest",
                if names.len() == 1 { "this build" } else { "these builds" },
            ),
            evidence,
            fix,
        ));
    }
    Ok(findings)
}

#[cfg(test)]
mod tests {
    use doctor_core::testutil::{Rpm, TempTree, rpm_database};
    use doctor_core::{Check, RootFs};

    use super::*;

    const UNSTABLE: &str = "[copr:copr.fedorainfracloud.org:group_regolith:regolith-unstable]\nbaseurl=https://download.copr.fedorainfracloud.org/results/@regolith/regolith-unstable/fedora-$releasever-$basearch/\nenabled=1\n";
    const X3MBOY: &str = "[copr:copr.fedorainfracloud.org:x3mboy:remontoire]\nbaseurl=https://download.copr.fedorainfracloud.org/results/x3mboy/remontoire/fedora-$releasever-$basearch/\nenabled=1\n";
    const BORISPF: &str = "[copr:copr.fedorainfracloud.org:borispf:regolith]\nbaseurl=https://download.copr.fedorainfracloud.org/results/borispf/regolith/fedora-$releasever-$basearch/\nenabled=1\n";

    fn vendor(name: &str, vendor: Option<&str>) -> Rpm {
        Rpm {
            vendor: vendor.map(str::to_owned),
            ..Rpm::new(name)
        }
    }

    fn tree(packages: &[Rpm], repos: &[(&str, &str)]) -> TempTree {
        let tree = TempTree::new();
        tree.file("/etc/os-release", "ID=fedora\nVERSION_ID=44\n")
            .file("/proc/sys/kernel/arch", "x86_64\n")
            .file(rpmdb::PATHS[0], rpm_database(packages));
        for (name, text) in repos {
            tree.file(&format!("/etc/yum.repos.d/{name}.repo"), text);
        }
        tree
    }

    fn findings(tree: &TempTree) -> Vec<Finding> {
        ForeignBuild
            .run(&doctor_core::Context::new(
                RootFs::new(tree.root()).unwrap(),
            ))
            .unwrap()
    }

    #[test]
    fn vendors_tell_the_source() {
        let source = Source::of;
        assert_eq!(
            source(Some("Fedora Copr - user borispf")),
            Source::Copr("borispf".into())
        );
        assert_eq!(
            source(Some("Fedora Copr - group @someone")),
            Source::Copr("@someone".into())
        );
        assert_eq!(
            source(Some("Fedora Copr - group someone")),
            Source::Copr("@someone".into())
        );
        assert_eq!(source(Some("Fedora Project")), Source::Fedora);
        assert_eq!(source(None), Source::None);
        assert_eq!(source(Some("  ")), Source::None);
        assert_eq!(source(Some("Acme")), Source::Other("Acme".into()));
        assert_eq!(
            source(Some("Fedora Copr - nobody")),
            Source::Other("Fedora Copr - nobody".into())
        );
    }

    #[test]
    fn regolith_and_unrelated_packages_are_quiet() {
        let tree = tree(
            &[
                Rpm::regolith("regolith-desktop"),
                Rpm::regolith("remontoire"),
                Rpm::new("bash"),
                vendor("htop", Some("Fedora Copr - user someone")),
                // Fedora's own build of a name Fedora has too.
                Rpm::new("gnome-flashback"),
            ],
            &[("unstable", UNSTABLE)],
        );
        assert!(findings(&tree).is_empty());
        // Off Fedora nothing is read.
        tree.file("/etc/os-release", "ID=ubuntu\n");
        assert!(findings(&tree).is_empty());
    }

    #[test]
    fn another_copr_is_named_with_the_commands_that_switch_back() {
        let tree = tree(
            &[
                Rpm::regolith("regolith-desktop"),
                vendor("regolith-look-ayu", Some("Fedora Copr - user borispf")),
                vendor("ilia", Some("Fedora Copr - user borispf")),
            ],
            &[("unstable", UNSTABLE), ("borispf", BORISPF)],
        );
        let found = findings(&tree);
        assert_eq!(found.len(), 1);
        let f = &found[0];
        assert_eq!(f.id, ForeignBuild::ID);
        assert_eq!(f.severity, Severity::Warning);
        assert_eq!(
            f.message,
            "ilia, regolith-look-ayu come from the COPR of borispf (vendor `Fedora Copr - user borispf`), not from Regolith's COPR: Regolith neither built nor tested these builds, and dnf keeps taking them from wherever the version is highest"
        );
        let evidence: Vec<(Option<&str>, Option<&str>, Option<&str>)> = f
            .evidence
            .iter()
            .map(|e| (e.path.as_deref(), e.package.as_deref(), e.note.as_deref()))
            .collect();
        assert_eq!(
            evidence,
            [
                (
                    Some(rpmdb::PATHS[0]),
                    Some("ilia"),
                    Some("Fedora Copr - user borispf")
                ),
                (
                    Some(rpmdb::PATHS[0]),
                    Some("regolith-look-ayu"),
                    Some("Fedora Copr - user borispf")
                ),
            ]
        );
        assert_eq!(
            f.fixes[0].summary,
            "Switch to Regolith's builds: switch that COPR's repository off with `sudo dnf config-manager setopt copr:copr.fedorainfracloud.org:borispf:regolith.enabled=0`, then run `sudo dnf distro-sync --from-repo=copr:copr.fedorainfracloud.org:group_regolith:regolith-unstable ilia regolith-look-ayu`, which replaces them with Regolith's builds."
        );
    }

    #[test]
    fn a_build_without_a_vendor_and_no_regolith_repository() {
        let tree = tree(&[vendor("regolith-look-dracula", None)], &[]);
        let found = findings(&tree);
        assert_eq!(found.len(), 1);
        assert_eq!(
            found[0].message,
            "regolith-look-dracula comes from a build without a vendor, made outside COPR and Fedora, not from Regolith's COPR: Regolith neither built nor tested this build, and dnf keeps taking it from wherever the version is highest"
        );
        assert_eq!(found[0].evidence[0].note.as_deref(), Some("no-vendor"));
        assert_eq!(
            found[0].fixes[0].summary,
            "Switch to Regolith's builds: enable Regolith's COPR with `sudo dnf copr enable @regolith/regolith-unstable`, then run `sudo dnf distro-sync --from-repo=copr:copr.fedorainfracloud.org:group_regolith:regolith-unstable regolith-look-dracula`, which replaces it with Regolith's build."
        );
    }

    #[test]
    fn on_fedora_atomic_rpm_ostree_switches_after_the_repository_steps() {
        let packages = [vendor(
            "regolith-look-ayu",
            Some("Fedora Copr - user borispf"),
        )];
        let booted = tree(&packages, &[("unstable", UNSTABLE), ("borispf", BORISPF)]);
        booted.file(atomic::OSTREE_BOOTED, "");
        let found = findings(&booted);
        assert_eq!(found.len(), 1);
        let switch = "Switch to Regolith's builds: switch that COPR's repository off with `sudo dnf config-manager setopt copr:copr.fedorainfracloud.org:borispf:regolith.enabled=0`, then run `sudo rpm-ostree upgrade`. rpm-ostree takes a layered package from the repositories that are enabled when it builds a deployment, so the one you boot next has Regolith's build.";
        assert_eq!(found[0].fixes[0].summary, switch);
        // The advice layer leaves it as it is.
        assert_eq!(atomic::advice(switch), switch);

        // Without a Regolith repository, it is enabled first; an image's
        // os-release tells Atomic too.
        let image = tree(&packages, &[]);
        image.file(
            "/etc/os-release",
            "ID=fedora\nVERSION_ID=44\nVARIANT_ID=sway-atomic\n",
        );
        assert_eq!(
            findings(&image)[0].fixes[0].summary,
            "Switch to Regolith's builds: enable Regolith's COPR with `sudo dnf copr enable @regolith/regolith-unstable`, then run `sudo rpm-ostree upgrade`. rpm-ostree takes a layered package from the repositories that are enabled when it builds a deployment, so the one you boot next has Regolith's build."
        );
    }

    #[test]
    fn a_program_regolith_does_not_build_is_information() {
        let tree = tree(
            &[vendor("remontoire", Some("Fedora Copr - user x3mboy"))],
            &[("unstable", UNSTABLE), ("x3mboy", X3MBOY)],
        );
        let found = findings(&tree);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].severity, Severity::Info);
        assert_eq!(
            found[0].message,
            "remontoire comes from the COPR of x3mboy (vendor `Fedora Copr - user x3mboy`): Regolith's COPR does not build it for Fedora, so Regolith does not update it"
        );
        assert_eq!(
            found[0].fixes[0].summary,
            "Regolith has no build of it to switch to: keep it if you want it, or remove it with `sudo dnf remove remontoire`. To stop updates from there, switch the repository off: `sudo dnf config-manager setopt copr:copr.fedorainfracloud.org:x3mboy:remontoire.enabled=0`."
        );
    }

    #[test]
    fn sources_group_and_fedora_or_other_vendors_count() {
        let tree = tree(
            &[
                vendor("i3xrocks", Some("Fedora Project")),
                vendor("trawl", Some("Acme Builds")),
                vendor("trawld", Some("Acme Builds")),
                vendor("gnome-flashback", Some("Fedora Copr - group @gnome")),
            ],
            &[("unstable", UNSTABLE)],
        );
        let messages: Vec<String> = findings(&tree).into_iter().map(|f| f.message).collect();
        assert_eq!(messages.len(), 3);
        assert!(messages[0].starts_with("gnome-flashback comes from the COPR of @gnome (vendor `Fedora Copr - group @gnome`), not from"));
        assert!(messages[1].starts_with(
            "i3xrocks comes from Fedora's repositories (vendor `Fedora Project`), not from"
        ));
        assert!(messages[2].starts_with("trawl, trawld come from vendor `Acme Builds`, not from"));
    }

    #[test]
    fn real_packages_of_five_sources() {
        // rpm 6.0.2 on Fedora 44 wrote this database: two packages of
        // Regolith's COPR, remontoire from x3mboy's COPR, Fedora's
        // gnome-flashback, and two Regolith looks rebuilt with another
        // vendor and with none (tests/fixtures/rpmdb/README.md).
        let db = std::fs::read(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../tests/fixtures/rpmdb/fedora-44-vendors/rpmdb.sqlite"),
        )
        .unwrap();
        let tree = tree(
            &[Rpm::new("bash")],
            &[("unstable", UNSTABLE), ("x3mboy", X3MBOY)],
        );
        tree.file(rpmdb::PATHS[0], db);
        let found: Vec<(Severity, String, Vec<String>)> = findings(&tree)
            .into_iter()
            .map(|f| {
                let notes = f
                    .evidence
                    .iter()
                    .map(|e| {
                        format!(
                            "{}: {}",
                            e.package.as_deref().unwrap(),
                            e.note.as_deref().unwrap()
                        )
                    })
                    .collect();
                (f.severity, f.message, notes)
            })
            .collect();
        assert_eq!(
            found,
            [
                (
                    Severity::Warning,
                    "regolith-look-ayu comes from the COPR of borispf (vendor `Fedora Copr - user borispf`), not from Regolith's COPR: Regolith neither built nor tested this build, and dnf keeps taking it from wherever the version is highest".to_owned(),
                    vec!["regolith-look-ayu: Fedora Copr - user borispf".to_owned()],
                ),
                (
                    Severity::Warning,
                    "regolith-look-dracula comes from a build without a vendor, made outside COPR and Fedora, not from Regolith's COPR: Regolith neither built nor tested this build, and dnf keeps taking it from wherever the version is highest".to_owned(),
                    vec!["regolith-look-dracula: no-vendor".to_owned()],
                ),
                (
                    Severity::Info,
                    "remontoire comes from the COPR of x3mboy (vendor `Fedora Copr - user x3mboy`): Regolith's COPR does not build it for Fedora, so Regolith does not update it".to_owned(),
                    vec!["remontoire: Fedora Copr - user x3mboy".to_owned()],
                ),
            ]
        );
    }
}
