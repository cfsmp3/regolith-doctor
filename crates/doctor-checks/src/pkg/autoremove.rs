//! PKG-002: core Regolith packages that `apt autoremove` would remove.
//!
//! The marking follows apt's with its default configuration: the roots are
//! the installed packages not marked automatic, plus every `Essential: yes`,
//! `Protected: yes`, `Important: yes`, `Priority: required` and held
//! package; from them apt keeps every installed package that satisfies one
//! of their `Pre-Depends`, `Depends`, `Recommends` or `Suggests`
//! alternatives, and so on. Everything else is removable.
//!
//! On rpm systems the check asks the same of `dnf autoremove`
//! ([`super::rpm::autoremove`]).

use std::collections::BTreeMap;

use doctor_core::fix::{Edit, FileEdit, Proposal, Repair};
use doctor_core::installed::InstalledSet;
use doctor_core::{CheckError, Context, Evidence, Finding, Severity, apt_state, dpkg};

use super::{AutoremoveRisk, finding, is_rpm, of_package, read_status};

pub(super) fn run(cx: &Context) -> Result<Vec<Finding>, CheckError> {
    Ok(fixes(cx)?.into_iter().map(|p| p.finding).collect())
}

/// PKG-002's fix: each core package apt would remove is marked as manually
/// installed in `extended_states`, as `apt-mark manual` would.
pub(super) fn fixes(cx: &Context) -> Result<Vec<Proposal>, CheckError> {
    if is_rpm(cx)? {
        return super::rpm::autoremove::fixes(cx);
    }
    let packages = read_status(cx)?;
    let native = dpkg::native_architecture(&packages);
    let auto = apt_state::read_extended_states(&cx.fs, native)?.unwrap_or_default();
    let set = InstalledSet::new(&packages);
    let kept = kept(&set, &auto);
    let mut proposals = Vec::new();
    for (index, package) in set.packages().iter().enumerate() {
        let core = package.name() == META || package.provides.iter().any(|p| p.name == SESSION);
        if package.foreign || !core || kept[index] {
            continue;
        }
        let name = package.name();
        // Only an automatically installed package can be removable, so it
        // has a line in extended_states.
        let mut evidence = Evidence::file(apt_state::EXTENDED_STATES);
        evidence.line = auto.get(name).copied();
        proposals.push(Proposal {
            finding: finding(
                AutoremoveRisk::ID,
                AutoremoveRisk::FIX_CLASS,
                Severity::Error,
                format!(
                    "{name} is marked as automatically installed and nothing that apt keeps needs it, so `apt autoremove` would remove it and the desktop with it"
                ),
                vec![of_package(evidence, name)],
                format!("Mark {name} as manually installed: `apt-mark manual {name}`."),
            ),
            repair: Repair::Edits(vec![FileEdit {
                path: apt_state::EXTENDED_STATES.to_owned(),
                edit: Edit::MarkManual {
                    package: name.to_owned(),
                    native: native.map(str::to_owned),
                },
            }]),
        });
    }
    Ok(proposals)
}

/// The package that pulls the desktop in.
const META: &str = "regolith-desktop";
/// The virtual package every session package provides.
const SESSION: &str = "regolith-desktop-session";
/// The dependency fields apt follows when it marks what to keep: with its
/// defaults, `APT::AutoRemove::RecommendsImportant` and
/// `APT::AutoRemove::SuggestsImportant` are both true.
const KEEPING: [&str; 4] = ["Pre-Depends", "Depends", "Recommends", "Suggests"];

/// Which installed packages apt's autoremove keeps, by index into
/// `set.packages()`.
fn kept(set: &InstalledSet<'_>, auto: &BTreeMap<String, u32>) -> Vec<bool> {
    let packages = set.packages();
    let mut kept = vec![false; packages.len()];
    let mut queue: Vec<usize> = packages
        .iter()
        .enumerate()
        .filter(|(_, p)| !p.foreign && (!auto.contains_key(p.name()) || is_root(p.stanza)))
        .map(|(index, _)| index)
        .collect();
    for &index in &queue {
        kept[index] = true;
    }
    while let Some(index) = queue.pop() {
        for field in KEEPING {
            for group in packages[index].stanza.relations(field) {
                for alternative in &group {
                    for satisfier in set.satisfiers(alternative) {
                        if !kept[satisfier] {
                            kept[satisfier] = true;
                            queue.push(satisfier);
                        }
                    }
                }
            }
        }
    }
    kept
}

/// Whether apt keeps an installed package even when it is marked automatic:
/// essential, protected or important packages, `Priority: required` ones
/// and held ones.
fn is_root(stanza: &dpkg::Package) -> bool {
    ["Essential", "Protected", "Important"]
        .into_iter()
        .any(|field| stanza.is_yes(field))
        || stanza
            .field("Priority")
            .is_some_and(|p| p.eq_ignore_ascii_case("required"))
        || stanza.is_held()
}

#[cfg(test)]
mod tests {
    use doctor_core::Severity::Error;

    use super::super::testing::{dpkg, installed, stanza, tuples};
    use super::*;
    use crate::apt::testing::Tree;

    const STATES: &str = "/var/lib/apt/extended_states";

    fn auto(names: &[&str]) -> String {
        names
            .iter()
            .map(|n| format!("Package: {n}\nArchitecture: amd64\nAuto-Installed: 1\n\n"))
            .collect()
    }

    fn reported(tree: &Tree) -> Vec<(Option<u32>, Option<String>)> {
        tuples(&tree.run(AutoremoveRisk))
            .into_iter()
            .map(|(severity, path, line, package, _)| {
                assert_eq!((severity, path.as_str()), (Error, STATES));
                (line, package)
            })
            .collect()
    }

    fn desktop() -> Vec<String> {
        vec![
            dpkg(),
            installed(
                "regolith-desktop",
                "4.11.0-1regolith-resolute",
                &["Depends: regolith-desktop-session, regolith-wm-config"],
            ),
            installed(
                "regolith-session-sway",
                "1.3.1-1-1regolith-resolute",
                &["Provides: regolith-desktop-session"],
            ),
            installed(
                "regolith-session-flashback",
                "1.3.1-1-1regolith-resolute",
                &["Provides: regolith-desktop-session"],
            ),
            installed("regolith-wm-config", "4.13.1-1regolith-resolute", &[]),
        ]
    }

    #[test]
    fn a_manual_meta_package_keeps_every_session() {
        let tree = Tree::new();
        tree.file("/var/lib/dpkg/status", desktop().concat()).file(
            STATES,
            auto(&[
                "regolith-session-sway",
                "regolith-session-flashback",
                "regolith-wm-config",
            ]),
        );
        assert!(reported(&tree).is_empty());
    }

    #[test]
    fn everything_automatic_is_removable() {
        let tree = Tree::new();
        tree.file("/var/lib/dpkg/status", desktop().concat()).file(
            STATES,
            auto(&[
                "regolith-wm-config",
                "regolith-desktop",
                "regolith-session-sway",
                "regolith-session-flashback",
            ]),
        );
        assert_eq!(
            reported(&tree),
            [
                (Some(5), Some("regolith-desktop".into())),
                (Some(9), Some("regolith-session-sway".into())),
                (Some(13), Some("regolith-session-flashback".into())),
            ]
        );
    }

    const EVERY_CORE: [&str; 3] = [
        "regolith-desktop",
        "regolith-session-sway",
        "regolith-session-flashback",
    ];

    #[test]
    fn edges_that_keep_and_edges_that_do_not() {
        // A protected package recommends a session; an or-group keeps the
        // alternative that is installed. A relation no installed version
        // fulfils keeps nothing.
        let mut status = desktop();
        status.push(installed(
            "guard",
            "1",
            &[
                "Protected: yes",
                "Recommends: missing | regolith-session-sway (>= 1)",
            ],
        ));
        status.push(installed(
            "needs-new",
            "1",
            &["Depends: regolith-session-flashback (>= 9)"],
        ));
        let tree = Tree::new();
        tree.file("/var/lib/dpkg/status", status.concat()).file(
            STATES,
            auto(&[
                "regolith-desktop",
                "regolith-session-sway",
                "regolith-session-flashback",
                "guard",
            ]),
        );
        assert_eq!(
            reported(&tree),
            [
                (Some(1), Some("regolith-desktop".into())),
                (Some(9), Some("regolith-session-flashback".into())),
            ]
        );
    }

    #[test]
    fn suggests_keeps_like_recommends() {
        for field in ["Suggests", "Recommends"] {
            let mut status = desktop();
            status.push(installed(
                "user-tool",
                "1",
                &[&format!("{field}: regolith-desktop")],
            ));
            let tree = Tree::new();
            tree.file("/var/lib/dpkg/status", status.concat())
                .file(STATES, auto(&EVERY_CORE));
            assert!(reported(&tree).is_empty(), "{field}");
        }
    }

    #[test]
    fn roots_apt_adds_to_the_manual_packages() {
        // Each of these keeps the meta package, and the sessions through it,
        // even though it is marked automatic itself.
        for root in [
            "Essential: yes",
            "Protected: yes",
            "Important: yes",
            "Priority: required",
        ] {
            let mut status = desktop();
            status.push(installed(
                "base-thing",
                "1",
                &[root, "Depends: regolith-desktop"],
            ));
            let mut automatic = EVERY_CORE.to_vec();
            automatic.push("base-thing");
            let tree = Tree::new();
            tree.file("/var/lib/dpkg/status", status.concat())
                .file(STATES, auto(&automatic));
            assert!(reported(&tree).is_empty(), "{root}");
        }
        // A held package is a root too.
        let mut status = desktop();
        status[1] = stanza(
            "regolith-desktop",
            "hold ok installed",
            "4.11.0-1regolith-resolute",
            &["Depends: regolith-desktop-session, regolith-wm-config"],
        );
        let tree = Tree::new();
        tree.file("/var/lib/dpkg/status", status.concat())
            .file(STATES, auto(&EVERY_CORE));
        assert!(reported(&tree).is_empty());
        // `Priority: optional` is not.
        let mut status = desktop();
        status.push(installed(
            "base-thing",
            "1",
            &["Priority: optional", "Depends: regolith-desktop"],
        ));
        let mut automatic = EVERY_CORE.to_vec();
        automatic.push("base-thing");
        let tree = Tree::new();
        tree.file("/var/lib/dpkg/status", status.concat())
            .file(STATES, auto(&automatic));
        assert_eq!(reported(&tree).len(), 3);
    }

    #[test]
    fn without_extended_states_nothing_is_automatic() {
        let tree = Tree::new();
        tree.file("/var/lib/dpkg/status", desktop().concat());
        assert!(reported(&tree).is_empty());
    }
}
