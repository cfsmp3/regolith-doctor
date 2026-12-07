//! PKG-002 on rpm systems: core Regolith packages `dnf autoremove` would
//! remove.
//!
//! dnf5 records why each installed package is installed in its system
//! state, [`PACKAGES_TOML`]: `User`, `Group`, `External User`, or
//! `Dependency` and `Weak Dependency` for what it pulled in. `dnf
//! autoremove` removes the packages installed as a dependency that no
//! package it keeps needs. The doctor works that out from rpm's database:
//! the roots are the packages not installed as a dependency (those the
//! state does not list included) and the protected ones; from them dnf
//! keeps every installed package that provides a name, or owns a path,
//! one of their requires or recommends names (dnf installs weak
//! dependencies by default), and every package that supplements a name a
//! kept package provides, and so on. Versions are not compared and every
//! name of a rich dependency counts, so the doctor keeps at least what
//! dnf keeps; like dnf it keeps every provider of a required name.

use std::collections::{BTreeMap, BTreeSet};

use doctor_core::fix::{Command, Proposal, Repair};
use doctor_core::installed;
use doctor_core::rpmdb::RpmPackage;
use doctor_core::{CheckError, Context, Evidence, FixClass, RootFs, Severity};

use super::super::{AutoremoveRisk, finding, of_package};
use crate::dnf::model;

/// dnf5's record of why each installed package is installed.
pub(in crate::pkg) const PACKAGES_TOML: &str = "/usr/lib/sysimage/libdnf5/packages.toml";

/// The package that pulls the desktop in.
const META: &str = "regolith-desktop";
/// The name every session package provides.
const SESSION: &str = "regolith-desktop-session";

/// The reasons that make a package removable once nothing needs it.
const DEPENDENCY: &str = "Dependency";
const WEAK_DEPENDENCY: &str = "Weak Dependency";

/// The words of a rich dependency that are not names.
const OPERATORS: [&str; 7] = ["and", "or", "if", "else", "unless", "with", "without"];
const COMPARATORS: [&str; 6] = ["<", ">", "=", "<=", ">=", "<=>"];

/// The reason dnf5 records for each `name.arch`, with its line.
type Reasons = BTreeMap<String, (String, Option<u32>)>;

/// dnf5's reasons; `None` when the state file does not exist.
fn read_reasons(fs: &RootFs) -> Result<Option<Reasons>, CheckError> {
    let Some(text) = fs.read_to_string(PACKAGES_TOML)? else {
        return Ok(None);
    };
    let table: toml::Table = toml::from_str(&text)
        .map_err(|e| CheckError::Other(format!("{PACKAGES_TOML} is not valid TOML: {e}")))?;
    // dnf5 writes one `"name.arch" = {reason = "…"}` line per package.
    let mut lines: BTreeMap<&str, u32> = BTreeMap::new();
    for (i, line) in text.lines().enumerate() {
        if let Some(rest) = line.trim_start().strip_prefix('"') {
            if let Some(end) = rest.find('"') {
                lines.entry(&rest[..end]).or_insert(i as u32 + 1);
            }
        }
    }
    let mut reasons = Reasons::new();
    if let Some(packages) = table.get("packages").and_then(|p| p.as_table()) {
        for (key, value) in packages {
            if let Some(reason) = value.get("reason").and_then(|r| r.as_str()) {
                reasons.insert(
                    key.clone(),
                    (reason.to_owned(), lines.get(key.as_str()).copied()),
                );
            }
        }
    }
    Ok(Some(reasons))
}

/// The `name.arch` of each package dnf5 records as installed as a
/// dependency or a weak dependency; `None` when the state file does not
/// exist.
pub(in crate::pkg) fn dependencies(fs: &RootFs) -> Result<Option<BTreeSet<String>>, CheckError> {
    Ok(read_reasons(fs)?.map(|reasons| {
        reasons
            .into_iter()
            .filter(|(_, (reason, _))| matches!(reason.as_str(), DEPENDENCY | WEAK_DEPENDENCY))
            .map(|(name_arch, _)| name_arch)
            .collect()
    }))
}

/// The names of dnf5's `protected_packages`: the default (`dnf5` and the
/// names in `/etc/dnf/protected.d/*.conf`) with what the main
/// configuration adds, as dnf5 resolves them: a `glob:<path>` item stands
/// for the words of the files its pattern matches (lines starting with
/// `#` left out), the pattern's wildcards in its last part.
fn read_protected(fs: &RootFs) -> Result<BTreeSet<String>, CheckError> {
    let mut names = BTreeSet::new();
    for item in model::protected_packages(fs)? {
        let Some(pattern) = item.strip_prefix("glob:") else {
            names.insert(item);
            continue;
        };
        let (dir, file) = pattern.rsplit_once('/').unwrap_or(("", pattern));
        let dir = if dir.is_empty() { "/" } else { dir };
        for name in fs.read_dir(dir)? {
            // `*` does not match a leading dot, as for glob(3).
            if !model::glob_match(file, &name) || (name.starts_with('.') && !file.starts_with('.'))
            {
                continue;
            }
            let Some(text) = fs.read_to_string(model::in_directory(dir, &name))? else {
                continue;
            };
            for line in text.lines().map(|l| l.trim_matches([' ', '\t', '\r'])) {
                if line.starts_with('#') {
                    continue;
                }
                names.extend(model::split_list(line));
            }
        }
    }
    Ok(names)
}

/// The names a dependency can be satisfied by: the name or path itself,
/// or every name of a rich dependency such as `(a or b)`.
pub(in crate::pkg) fn dependency_names(dependency: &str) -> Vec<&str> {
    if !dependency.starts_with('(') {
        return vec![dependency];
    }
    let mut names = Vec::new();
    let mut after_comparator = false;
    for word in dependency.split(|c: char| c.is_whitespace() || c == '(' || c == ')') {
        if word.is_empty() || OPERATORS.contains(&word) {
            continue;
        }
        if COMPARATORS.contains(&word) {
            after_comparator = true;
            continue;
        }
        if after_comparator {
            after_comparator = false;
            continue;
        }
        names.push(word);
    }
    names
}

/// Which packages `dnf autoremove` keeps, by index.
fn kept(packages: &[RpmPackage], reasons: &Reasons, protected: &BTreeSet<String>) -> Vec<bool> {
    let mut by_name: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    let mut supplementers: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for (i, package) in packages.iter().enumerate() {
        by_name.entry(package.name.as_str()).or_default().push(i);
        for (provided, _) in &package.provides {
            by_name.entry(provided.as_str()).or_default().push(i);
        }
        for file in &package.files {
            by_name.entry(file.as_str()).or_default().push(i);
        }
        for supplement in &package.supplements {
            for name in dependency_names(supplement) {
                supplementers.entry(name).or_default().push(i);
            }
        }
    }
    let mut kept = vec![false; packages.len()];
    let mut queue: Vec<usize> = packages
        .iter()
        .enumerate()
        .filter(|(_, p)| {
            let reason = reasons.get(&p.name_arch()).map(|(r, _)| r.as_str());
            !matches!(reason, Some(DEPENDENCY | WEAK_DEPENDENCY)) || protected.contains(&p.name)
        })
        .map(|(i, _)| i)
        .collect();
    for &i in &queue {
        kept[i] = true;
    }
    while let Some(i) = queue.pop() {
        let package = &packages[i];
        let needed = package
            .requires
            .iter()
            .chain(&package.recommends)
            .flat_map(|d| dependency_names(d))
            .flat_map(|name| by_name.get(name).into_iter().flatten());
        let provided = std::iter::once(package.name.as_str())
            .chain(package.provides.iter().map(|(n, _)| n.as_str()));
        let supplementing = provided.flat_map(|name| supplementers.get(name).into_iter().flatten());
        let more: Vec<usize> = needed.chain(supplementing).copied().collect();
        for j in more {
            if !kept[j] {
                kept[j] = true;
                queue.push(j);
            }
        }
    }
    kept
}

/// PKG-002 on rpm systems, with the dnf command that fixes each finding.
pub(in crate::pkg) fn fixes(cx: &Context) -> Result<Vec<Proposal>, CheckError> {
    let Some(packages) = installed::rpm_packages(&cx.fs)? else {
        return Ok(Vec::new());
    };
    // Without dnf5's state nothing tells what dnf installed as a
    // dependency.
    let Some(reasons) = read_reasons(&cx.fs)? else {
        return Ok(Vec::new());
    };
    let protected = read_protected(&cx.fs)?;
    let kept = kept(&packages, &reasons, &protected);
    let mut proposals = Vec::new();
    for (i, package) in packages.iter().enumerate() {
        let core = package.name == META || package.provides.iter().any(|(n, _)| n == SESSION);
        if !core || kept[i] {
            continue;
        }
        let name = &package.name;
        // A package dnf removes has a recorded reason; the default only
        // keeps the types whole.
        let (reason, line) = reasons
            .get(&package.name_arch())
            .map_or((DEPENDENCY.to_owned(), None), Clone::clone);
        let mark = if reason == WEAK_DEPENDENCY {
            "weak"
        } else {
            "dependency"
        };
        let command = Command {
            command: format!("sudo dnf mark user {name}"),
            undo: Some(format!("sudo dnf mark {mark} {name}")),
        };
        let mut evidence = Evidence::file(PACKAGES_TOML).with_note(reason.clone());
        evidence.line = line;
        proposals.push(Proposal {
            finding: finding(
                AutoremoveRisk::ID,
                FixClass::Guided,
                Severity::Error,
                format!(
                    "{name} is marked as installed as a {} and nothing that dnf keeps needs it, so `dnf autoremove` would remove it and the desktop with it",
                    reason.to_lowercase()
                ),
                vec![of_package(evidence, name)],
                format!(
                    "Mark {name} as installed by you: run `{}`; `{}` undoes it.",
                    command.command,
                    command.undo.as_deref().unwrap_or_default()
                ),
            ),
            repair: Repair::Command(command),
        });
    }
    Ok(proposals)
}

#[cfg(test)]
mod tests {
    use doctor_core::testutil::{Rpm, RpmFile, TempTree, rpm_database};
    use doctor_core::{Check, Context, RootFs, rpmdb};

    use super::*;

    /// The core packages, a user tool and the given extra packages.
    fn system(extra: Vec<Rpm>) -> Vec<Rpm> {
        let mut desktop = Rpm::regolith("regolith-desktop");
        desktop.arch = Some("noarch".into());
        desktop.requires = vec![SESSION.into()];
        let mut sway = Rpm::regolith("regolith-session-sway");
        sway.provides = vec![SESSION.into()];
        sway.requires = vec!["/usr/bin/sway".into()];
        let mut flashback = Rpm::regolith("regolith-session-flashback");
        flashback.provides = vec![SESSION.into()];
        let sway_wm =
            Rpm::regolith("sway-regolith").with_files(vec![RpmFile::regular("/usr/bin/sway", "")]);
        let mut all = vec![desktop, sway, flashback, sway_wm, Rpm::new("bash")];
        all.extend(extra);
        all
    }

    fn tree(packages: &[Rpm], reasons: &[(&str, &str)]) -> TempTree {
        let tree = TempTree::new();
        let mut state = "version = \"1.0\"\n\n[packages]\n".to_owned();
        for (name_arch, reason) in reasons {
            state.push_str(&format!("\"{name_arch}\" = {{reason = \"{reason}\"}}\n"));
        }
        tree.file("/etc/os-release", "ID=fedora\nVERSION_ID=44\n")
            .file(rpmdb::PATHS[0], rpm_database(packages))
            .file(PACKAGES_TOML, state);
        tree
    }

    fn proposals(tree: &TempTree) -> Vec<Proposal> {
        let cx = Context::new(RootFs::new(tree.root()).unwrap());
        assert_eq!(
            AutoremoveRisk.run(&cx).unwrap().len(),
            AutoremoveRisk.fixes(&cx).unwrap().len()
        );
        AutoremoveRisk.fixes(&cx).unwrap()
    }

    /// `(package, note, line)` of each finding.
    fn reported(tree: &TempTree) -> Vec<(String, String, Option<u32>)> {
        proposals(tree)
            .iter()
            .map(|p| {
                let e = &p.finding.evidence[0];
                assert_eq!(e.path.as_deref(), Some(PACKAGES_TOML));
                (e.package.clone().unwrap(), e.note.clone().unwrap(), e.line)
            })
            .collect()
    }

    const USER: &str = "User";

    #[test]
    fn a_desktop_installed_as_a_dependency_that_nothing_needs() {
        let reasons = [
            ("regolith-desktop.noarch", DEPENDENCY),
            ("regolith-session-sway.x86_64", USER),
            ("regolith-session-flashback.x86_64", USER),
            ("sway-regolith.x86_64", DEPENDENCY),
        ];
        let tree = tree(&system(vec![]), &reasons);
        assert_eq!(
            reported(&tree),
            [(
                "regolith-desktop".to_owned(),
                DEPENDENCY.to_owned(),
                Some(4)
            )]
        );
        let proposal = &proposals(&tree)[0];
        assert_eq!(
            proposal.finding.message,
            "regolith-desktop is marked as installed as a dependency and nothing that dnf keeps needs it, so `dnf autoremove` would remove it and the desktop with it"
        );
        assert_eq!(
            proposal.finding.fixes[0].summary,
            "Mark regolith-desktop as installed by you: run `sudo dnf mark user regolith-desktop`; `sudo dnf mark dependency regolith-desktop` undoes it."
        );
        let Repair::Command(command) = &proposal.repair else {
            panic!("{:?}", proposal.repair);
        };
        assert_eq!(command.command, "sudo dnf mark user regolith-desktop");
        // Installed by the user again: nothing to report.
        let tree = self::tree(
            &system(vec![]),
            &[
                ("regolith-desktop.noarch", USER),
                ("regolith-session-sway.x86_64", DEPENDENCY),
                ("regolith-session-flashback.x86_64", DEPENDENCY),
            ],
        );
        // The desktop requires a session: every provider is kept, as dnf
        // keeps them.
        assert!(reported(&tree).is_empty());
    }

    #[test]
    fn everything_as_a_dependency_and_what_still_keeps_it() {
        let all_dependencies = [
            ("regolith-desktop.noarch", WEAK_DEPENDENCY),
            ("regolith-session-sway.x86_64", DEPENDENCY),
            ("regolith-session-flashback.x86_64", DEPENDENCY),
            ("sway-regolith.x86_64", DEPENDENCY),
        ];
        let tree = tree(&system(vec![]), &all_dependencies);
        let names: Vec<String> = reported(&tree).into_iter().map(|r| r.0).collect();
        assert_eq!(
            names,
            [
                "regolith-desktop",
                "regolith-session-sway",
                "regolith-session-flashback"
            ]
        );
        let undo = proposals(&tree)[0].finding.fixes[0].summary.clone();
        assert!(
            undo.contains("`sudo dnf mark weak regolith-desktop` undoes it"),
            "{undo}"
        );
        // A user package that recommends the desktop keeps it, and the
        // desktop keeps the sessions.
        let mut meta = Rpm::new("my-setup");
        meta.recommends = vec!["regolith-desktop".into()];
        let tree = self::tree(&system(vec![meta.clone()]), &all_dependencies);
        assert!(reported(&tree).is_empty());
        // So does a rich dependency naming one session, and a package that
        // supplements something kept.
        let mut rich = Rpm::new("my-setup");
        rich.requires = vec!["(regolith-session-sway if wayland-session)".into()];
        let tree = self::tree(&system(vec![rich]), &all_dependencies);
        let names: Vec<String> = reported(&tree).into_iter().map(|r| r.0).collect();
        assert_eq!(names, ["regolith-desktop", "regolith-session-flashback"]);
        let mut sup = Rpm::regolith("regolith-session-flashback");
        sup.provides = vec![SESSION.into()];
        sup.supplements = vec!["(bash and gnome-flashback)".into()];
        let mut packages = system(vec![]);
        packages[2] = sup;
        let tree = self::tree(&packages, &all_dependencies);
        let names: Vec<String> = reported(&tree).into_iter().map(|r| r.0).collect();
        // bash, not listed, counts as installed by the user.
        assert_eq!(names, ["regolith-desktop", "regolith-session-sway"]);
        // A protected package is never removed.
        let tree = self::tree(&system(vec![]), &all_dependencies);
        tree.file(
            "/etc/dnf/protected.d/regolith.conf",
            "# keep the desktop\nregolith-desktop\n",
        );
        assert!(reported(&tree).is_empty());
    }

    #[test]
    fn without_dnf5_state_or_on_dpkg_systems_nothing_is_reported() {
        let tree = tree(&system(vec![]), &[("regolith-desktop.noarch", DEPENDENCY)]);
        assert_eq!(reported(&tree).len(), 1);
        std::fs::remove_file(tree.path(PACKAGES_TOML)).unwrap();
        assert!(reported(&tree).is_empty());
        let tree = self::tree(&system(vec![]), &[("regolith-desktop.noarch", DEPENDENCY)]);
        tree.file("/etc/os-release", "ID=debian\n");
        assert!(reported(&tree).is_empty());
        tree.file("/etc/os-release", "ID=fedora\n")
            .file(PACKAGES_TOML, "[packages\n");
        let cx = Context::new(RootFs::new(tree.root()).unwrap());
        assert!(AutoremoveRisk.run(&cx).is_err());
    }

    #[test]
    fn state_files_with_other_shapes() {
        let reasons = [("regolith-desktop.noarch", DEPENDENCY)];
        let tree = tree(&system(vec![]), &reasons);
        let fs = RootFs::new(tree.root()).unwrap();
        // A state without packages (what dnf5 writes before its first
        // transaction), entries without a reason, and a line opening a
        // quote it does not close (inside a multi-line string).
        tree.file(PACKAGES_TOML, "version = \"1.0\"\n");
        assert_eq!(dependencies(&fs).unwrap().unwrap().len(), 0);
        tree.file(
            PACKAGES_TOML,
            "version = \"1.0\"\nnote = \"\"\"\n\"open\n\"\"\"\n[packages]\n\"regolith-desktop.noarch\" = {from_repo = \"copr\"}\n\"sway-regolith.x86_64\" = {reason = \"Dependency\"}\n",
        );
        assert_eq!(
            dependencies(&fs)
                .unwrap()
                .unwrap()
                .into_iter()
                .collect::<Vec<_>>(),
            ["sway-regolith.x86_64"]
        );
        // The desktop, whose reason dnf5 does not record, counts as
        // installed by the user: nothing to report.
        assert!(reported(&tree).is_empty());
    }

    #[test]
    fn rich_dependency_names() {
        assert_eq!(dependency_names("bash"), ["bash"]);
        assert_eq!(dependency_names("/usr/bin/sh"), ["/usr/bin/sh"]);
        assert_eq!(
            dependency_names("(sway-regolith >= 1.10 or (i3 if xorg-x11-server-Xorg))"),
            ["sway-regolith", "i3", "xorg-x11-server-Xorg"]
        );
        assert_eq!(dependency_names("(pkg with pkg < 2.0)"), ["pkg", "pkg"]);
    }

    #[test]
    fn packages_installed_as_dependencies() {
        let reasons = [
            ("regolith-desktop.noarch", WEAK_DEPENDENCY),
            ("sway-regolith.x86_64", DEPENDENCY),
            ("bash.x86_64", USER),
        ];
        let tree = tree(&system(vec![]), &reasons);
        let fs = RootFs::new(tree.root()).unwrap();
        assert_eq!(
            dependencies(&fs)
                .unwrap()
                .unwrap()
                .into_iter()
                .collect::<Vec<_>>(),
            ["regolith-desktop.noarch", "sway-regolith.x86_64"]
        );
        std::fs::remove_file(tree.path(PACKAGES_TOML)).unwrap();
        assert_eq!(dependencies(&fs).unwrap(), None);
    }

    #[test]
    fn protected_packages_of_the_main_configuration() {
        let reasons = [("regolith-desktop.noarch", DEPENDENCY)];
        let protected = |tree: &TempTree| {
            let fs = RootFs::new(tree.root()).unwrap();
            read_protected(&fs).unwrap().into_iter().collect::<Vec<_>>()
        };
        // Fedora 44 and 45 as installed: the default, and the drop-ins of
        // the setup and sudo packages, which /etc/dnf/protected.d repeats.
        let tree = tree(&system(vec![]), &reasons);
        tree.file(
            "/usr/share/dnf5/libdnf.conf.d/protect-setup.conf",
            "[main]\nprotected_packages = setup\n",
        )
        .file(
            "/usr/share/dnf5/libdnf.conf.d/protect-sudo.conf",
            "[main]\nprotected_packages = sudo\n",
        )
        .file("/etc/dnf/protected.d/setup.conf", "setup\n")
        .file("/etc/dnf/protected.d/sudo.conf", "sudo\n")
        .file("/etc/dnf/protected.d/.hidden.conf", "hidden\n")
        .file("/etc/dnf/protected.d/notes.txt", "notes\n")
        .dir("/etc/dnf/protected.d/dir.conf");
        assert_eq!(protected(&tree), ["dnf5", "setup", "sudo"]);
        assert_eq!(reported(&tree).len(), 1);
        // protected_packages in dnf.conf: dnf autoremove keeps the
        // desktop and what it needs.
        tree.file(
            "/etc/dnf/dnf.conf",
            "[main]\nprotected_packages=regolith-desktop\n",
        );
        assert_eq!(
            protected(&tree),
            ["dnf5", "regolith-desktop", "setup", "sudo"]
        );
        assert!(reported(&tree).is_empty());
        // An empty value drops what came before it (a key repeated in one
        // file keeps its last value only, so the drop-in sets it); files
        // of names may hold several on a line.
        tree.file(
            "/etc/dnf/libdnf5.conf.d/zz-reset.conf",
            "[main]\nprotected_packages=\n",
        )
        .file(
            "/etc/dnf/dnf.conf",
            "[main]\nprotected_packages=glob:/etc/regolith-keep/*.list, mine\n",
        )
        .file(
            "/etc/regolith-keep/a.list",
            "  # kept\n\nregolith-desktop regolith-session-sway\r\n",
        );
        assert_eq!(
            protected(&tree),
            ["mine", "regolith-desktop", "regolith-session-sway"]
        );
        tree.file(
            "/etc/dnf/dnf.conf",
            "[main]\nprotected_packages=,glob:top.list\n",
        )
        .file("/top.list", "top\n");
        assert_eq!(protected(&tree), ["top"]);
    }
}
