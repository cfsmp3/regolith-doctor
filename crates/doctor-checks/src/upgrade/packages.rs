//! The packages: what the target's `Packages` lists mean for the installed
//! Regolith packages.
//!
//! The lists are every regular file directly in the directory whose name
//! ends in `_Packages`, read in byte order of names; only stanzas with a
//! valid version and the native architecture or `all` count. A package's
//! offered version is its newest counted one; of equal versions the first
//! read wins.
//!
//! Everything is judged against one view of the upgraded system, fixed
//! before any verdict: an installed package (native or `all`) at its
//! offered version when that is newer and the package is not held, at its
//! installed version otherwise, and any package not installed available
//! at its offered version. Dependencies are matched with the relation
//! rules of the package checks; conflicts as PKG-005 matches them.

use std::collections::{BTreeMap, BTreeSet};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use doctor_core::dpkg::{self, Package};
use doctor_core::installed::{Installed, InstalledSet};
use doctor_core::relation::{self, Alternative, Offer};
use doctor_core::version::Version;

use super::{Dependency, Evidence, Kind, Reason, UpgradeError, Verdict};
use crate::data;
use crate::pkg::is_regolith;

/// The dependency fields an installation must satisfy, in the order they
/// are looked at.
const NEEDED: [&str; 2] = ["Pre-Depends", "Depends"];
/// The fields that declare a conflict.
const DECLARING: [&str; 2] = ["Conflicts", "Breaks"];
/// The suffix of the list files that are read.
const SUFFIX: &[u8] = b"_Packages";

/// One package version the lists offer.
#[derive(Debug)]
struct Listed {
    stanza: Package,
    version: Version,
    provides: Vec<Alternative>,
    /// Index of its file in [`Lists::files`].
    file: usize,
}

impl Listed {
    fn offer(&self) -> Offer<'_> {
        Offer {
            name: &self.stanza.name,
            version: Some(&self.version),
            provides: &self.provides,
        }
    }

    fn written_version(&self) -> String {
        self.stanza.version.clone().unwrap_or_default()
    }
}

/// The target's package lists.
#[derive(Debug)]
pub(super) struct Lists {
    /// The directory as given.
    pub directory: String,
    /// The list files' names, in the order read.
    pub files: Vec<String>,
    /// How many stanzas counted.
    pub stanzas: usize,
    /// The offered version of each package name.
    offered: BTreeMap<String, Listed>,
    /// Offered package names by the names they provide.
    providers: BTreeMap<String, BTreeSet<String>>,
}

impl Lists {
    /// Reads the `*_Packages` files of `dir` for the native architecture
    /// (`all` only when it is unknown).
    pub fn read(dir: &Path, native: Option<&str>) -> Result<Lists, UpgradeError> {
        let shown = dir.to_string_lossy().into_owned();
        let usage = |what: &str| UpgradeError::Usage(format!("--lists {shown}: {what}"));
        match std::fs::metadata(dir) {
            Ok(meta) if meta.is_dir() => {}
            Ok(_) => return Err(usage("not a directory")),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(usage("no such directory"));
            }
            Err(e) => {
                return Err(UpgradeError::Unreadable(format!(
                    "cannot read {shown}: {e}"
                )));
            }
        }
        let unreadable =
            |e: std::io::Error| UpgradeError::Unreadable(format!("cannot read {shown}: {e}"));
        let mut names = Vec::new();
        for entry in std::fs::read_dir(dir).map_err(unreadable)? {
            let entry = entry.map_err(unreadable)?;
            let name = entry.file_name();
            if name.as_bytes().ends_with(SUFFIX) && entry.file_type().map_err(unreadable)?.is_file()
            {
                names.push(name);
            }
        }
        if names.is_empty() {
            return Err(usage("no `*_Packages` file in it"));
        }
        names.sort_by(|a, b| a.as_bytes().cmp(b.as_bytes()));

        let mut lists = Lists {
            directory: shown.clone(),
            files: names
                .iter()
                .map(|n| n.to_string_lossy().into_owned())
                .collect(),
            stanzas: 0,
            offered: BTreeMap::new(),
            providers: BTreeMap::new(),
        };
        for (file, name) in names.iter().enumerate() {
            let path = dir.join(name);
            let bytes = std::fs::read(&path).map_err(|e| {
                UpgradeError::Unreadable(format!("cannot read {}: {e}", path.display()))
            })?;
            let text = String::from_utf8_lossy(&bytes);
            for stanza in dpkg::stanzas(&text) {
                let arch = stanza.architecture.as_deref();
                if !(arch == Some("all") || arch.is_some() && arch == native) {
                    continue;
                }
                let Some(version) = stanza.parsed_version() else {
                    continue;
                };
                lists.stanzas += 1;
                if lists
                    .offered
                    .get(&stanza.name)
                    .is_some_and(|best| best.version >= version)
                {
                    continue;
                }
                let listed = Listed {
                    provides: stanza.provides(),
                    stanza,
                    version,
                    file,
                };
                lists.offered.insert(listed.stanza.name.clone(), listed);
            }
        }
        for listed in lists.offered.values() {
            for provided in &listed.provides {
                lists
                    .providers
                    .entry(provided.name.clone())
                    .or_default()
                    .insert(listed.stanza.name.clone());
            }
        }
        Ok(lists)
    }

    /// The newest counted version the lists offer of the package `name`,
    /// as written; `None` when no counted stanza has the name.
    pub fn offered_version(&self, name: &str) -> Option<String> {
        self.offered.get(name).map(Listed::written_version)
    }

    /// Evidence at a listed stanza's `Package:` line.
    fn at(&self, listed: &Listed) -> Evidence {
        Evidence::at(
            &self.files[listed.file],
            listed.stanza.line,
            format!("offered {}", listed.written_version()),
        )
    }
}

/// A package that satisfies an alternative in the view.
#[derive(Debug, Clone, Copy)]
struct Satisfier<'v> {
    name: &'v str,
    /// Whether it is an installed package (rather than one the lists
    /// offer that is not installed).
    installed: bool,
}

/// The upgraded system, fixed before anything is judged.
struct View<'v, 'a> {
    set: &'v InstalledSet<'a>,
    lists: &'v Lists,
    /// Native installed packages by name (the first stanza of a name).
    by_name: BTreeMap<&'a str, usize>,
    /// For each installed package, its offered version when it figures
    /// at that version in the view.
    upgraded: Vec<Option<&'v Listed>>,
    /// Native installed packages by their name and the names their view
    /// version provides.
    candidates: BTreeMap<&'v str, BTreeSet<usize>>,
}

impl<'v, 'a> View<'v, 'a> {
    fn new(set: &'v InstalledSet<'a>, lists: &'v Lists) -> Self {
        let mut by_name = BTreeMap::new();
        let mut upgraded = Vec::with_capacity(set.packages().len());
        for (index, package) in set.packages().iter().enumerate() {
            if !package.foreign {
                by_name.entry(package.stanza.name.as_str()).or_insert(index);
            }
            let newer = lists.offered.get(package.name()).filter(|listed| {
                !package.foreign
                    && !package.stanza.is_held()
                    && package
                        .version
                        .as_ref()
                        .is_some_and(|v| listed.version > *v)
            });
            upgraded.push(newer);
        }
        let mut view = View {
            set,
            lists,
            by_name,
            upgraded,
            candidates: BTreeMap::new(),
        };
        let mut candidates: BTreeMap<&'v str, BTreeSet<usize>> = BTreeMap::new();
        for (index, package) in set.packages().iter().enumerate() {
            if package.foreign {
                continue;
            }
            candidates
                .entry(package.stanza.name.as_str())
                .or_default()
                .insert(index);
            for provided in view.provides(index) {
                candidates
                    .entry(provided.name.as_str())
                    .or_default()
                    .insert(index);
            }
        }
        view.candidates = candidates;
        view
    }

    fn package(&self, index: usize) -> &'v Installed<'a> {
        &self.set.packages()[index]
    }

    /// What an installed package provides in the view.
    fn provides(&self, index: usize) -> &'v [Alternative] {
        match self.upgraded[index] {
            Some(listed) => &listed.provides,
            None => &self.package(index).provides,
        }
    }

    /// What an installed package offers to dependencies in the view.
    fn offer(&self, index: usize) -> Offer<'v> {
        match self.upgraded[index] {
            Some(listed) => listed.offer(),
            None => self.package(index).offer(),
        }
    }

    /// The `Conflicts` and `Breaks` of an installed package's view version.
    fn conflicts(&self, index: usize) -> Vec<(Alternative, String)> {
        match self.upgraded[index] {
            Some(listed) => declared(&listed.stanza),
            None => declared(self.package(index).stanza),
        }
    }

    /// The installed version of a name, as written.
    fn installed_version(&self, name: &str) -> Option<String> {
        self.by_name
            .get(name)
            .and_then(|&i| self.package(i).stanza.version.clone())
    }

    /// The offered version of a name, as written.
    fn offered_version(&self, name: &str) -> Option<String> {
        self.lists.offered.get(name).map(Listed::written_version)
    }

    /// The packages that satisfy an alternative in the view, sorted by
    /// name: installed packages at their view version, and offered
    /// packages that are not installed.
    fn satisfiers(&self, alternative: &Alternative) -> Vec<Satisfier<'v>> {
        let mut out: BTreeMap<&'v str, bool> = BTreeMap::new();
        for &index in self
            .candidates
            .get(alternative.name.as_str())
            .into_iter()
            .flatten()
        {
            if alternative.satisfied_by(&self.offer(index)) {
                out.insert(self.package(index).stanza.name.as_str(), true);
            }
        }
        let mut names: BTreeSet<&'v str> = self
            .lists
            .providers
            .get(&alternative.name)
            .into_iter()
            .flatten()
            .map(String::as_str)
            .collect();
        if let Some((name, _)) = self.lists.offered.get_key_value(&alternative.name) {
            names.insert(name.as_str());
        }
        for name in names {
            if self.by_name.contains_key(name) {
                continue;
            }
            let listed = &self.lists.offered[name];
            if alternative.satisfied_by(&listed.offer()) {
                out.entry(name).or_insert(false);
            }
        }
        out.into_iter()
            .map(|(name, installed)| Satisfier { name, installed })
            .collect()
    }

    /// Whether some alternative of a group is satisfiable in the view.
    fn satisfiable(&self, group: &[(Alternative, &str)]) -> bool {
        group.iter().any(|(a, _)| !self.satisfiers(a).is_empty())
    }

    /// Whether an installed package at its installed version satisfies
    /// the group.
    fn satisfied_now(&self, group: &[(Alternative, &str)]) -> bool {
        group
            .iter()
            .any(|(a, _)| !self.set.satisfiers(a).is_empty())
    }

    /// The installed packages, by name, that need the installed package at
    /// `index`: a `Pre-Depends` or `Depends` group of their installed
    /// version is satisfied now by it and by nothing else. If the upgrade
    /// removes it, they go too.
    fn dependents(&self, index: usize) -> Vec<&'a str> {
        let mut out = BTreeSet::new();
        for (other, package) in self.set.packages().iter().enumerate() {
            if other == index || package.foreign {
                continue;
            }
            let only_it = needed(package.stanza).iter().any(|group| {
                let satisfiers: Vec<usize> = group
                    .iter()
                    .flat_map(|(a, _)| self.set.satisfiers(a))
                    .collect();
                !satisfiers.is_empty() && satisfiers.iter().all(|&i| i == index)
            });
            if only_it {
                out.insert(package.stanza.name.as_str());
            }
        }
        out.into_iter().collect()
    }

    /// A dependency object for `name`, reached through `relation`.
    fn dependency(&self, name: &str, relation: &str) -> Dependency {
        Dependency {
            name: name.to_owned(),
            relation: relation.to_owned(),
            installed: self.installed_version(name),
            offered: self.offered_version(name),
        }
    }
}

/// A stanza's `Conflicts` and `Breaks` alternatives with their text.
fn declared(stanza: &Package) -> Vec<(Alternative, String)> {
    DECLARING
        .iter()
        .filter_map(|field| stanza.field(field))
        .flat_map(|text| {
            relation::parse_written(text)
                .into_iter()
                .flatten()
                .map(|(a, written)| (a, written.to_owned()))
                .collect::<Vec<_>>()
        })
        .collect()
}

/// `a`, `a and b`, `a, b and c`.
pub(super) fn and_list(names: &[&str]) -> String {
    match names {
        [] => String::new(),
        [one] => (*one).to_owned(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// A stanza's `Pre-Depends`, then `Depends`, groups with each
/// alternative's text.
fn needed(stanza: &Package) -> Vec<Vec<(Alternative, &str)>> {
    NEEDED
        .iter()
        .filter_map(|field| stanza.field(field))
        .flat_map(relation::parse_written)
        .collect()
}

/// The package verdicts.
pub(super) fn verdicts(status: &[Package], lists: &Lists) -> Vec<Verdict> {
    let set = InstalledSet::new(status);
    let view = View::new(&set, lists);
    let mut out = Vec::new();
    for (index, package) in set.packages().iter().enumerate() {
        if package.foreign
            || !is_regolith(package.stanza)
            || view.by_name.get(package.name()) != Some(&index)
        {
            continue;
        }
        // A package without a version has nothing to judge against.
        out.extend(
            package
                .version
                .iter()
                .flat_map(|installed| judge(&view, index, installed)),
        );
    }
    out
}

/// Every verdict about the installed Regolith package at `index`.
fn judge(view: &View<'_, '_>, index: usize, installed: &Version) -> Vec<Verdict> {
    let package = view.package(index);
    let stanza = package.stanza;
    let name = package.name();
    let lists = view.lists;
    let offered = lists.offered.get(name);
    let newer = offered.filter(|listed| listed.version > *installed);
    let held = stanza.is_held();
    let installed_text = stanza.version.clone().unwrap_or_default();

    let verdict = |kind: Kind, message: String| {
        let mut verdict = Verdict::new(kind, message);
        verdict.package = Some(name.to_owned());
        verdict.installed = Some(installed_text.clone());
        verdict.candidate = offered.map(Listed::written_version);
        verdict.evidence.push(Evidence::at(
            dpkg::STATUS,
            stanza.line,
            format!("installed {installed_text}"),
        ));
        if let Some(listed) = offered {
            verdict.evidence.push(lists.at(listed));
        }
        verdict
    };

    let mut out = Vec::new();
    match (offered, newer) {
        (None, _) => {
            let replacement = data::packages()
                .obsolete
                .iter()
                .find(|o| o.package == name)
                .map(|o| o.replaced_by.clone());
            let mut v = verdict(
                Kind::NoCandidate,
                match &replacement {
                    Some(r) => format!(
                        "{name} {installed_text} has no version in the target's lists; {r} replaces it"
                    ),
                    None => format!("{name} {installed_text} has no version in the target's lists"),
                },
            );
            v.replaced_by = replacement;
            out.push(v);
        }
        (Some(listed), None) => out.push(verdict(
            Kind::Stays,
            format!(
                "{name} stays at {installed_text}: the target offers nothing newer ({}), so the old release's build remains",
                listed.written_version()
            ),
        )),
        (Some(listed), Some(_)) if held => out.push(verdict(
            Kind::Held,
            format!(
                "{name} is held at {installed_text}, so the upgrade leaves it there although {} is offered",
                listed.written_version()
            ),
        )),
        (Some(_), Some(_)) => {}
    }

    let kept_back = newer
        .filter(|_| !held)
        .and_then(|listed| blocked(view, index, listed));
    let upgrades = newer.is_some() && !held && kept_back.is_none();
    if let Some((reason, dependency)) = kept_back {
        let new = newer.map(Listed::written_version).unwrap_or_default();
        let message = match reason {
            Reason::Unavailable => format!(
                "{name} {installed_text} is kept back: {new} needs {}, which nothing in the upgraded system satisfies",
                dependency.relation
            ),
            Reason::Conflict => format!(
                "{name} {installed_text} is kept back: {new} conflicts with {} (`{}`)",
                dependency.name, dependency.relation
            ),
        };
        let mut v = verdict(Kind::KeptBack, message);
        v.reason = Some(reason);
        v.dependency = Some(dependency);
        out.push(v);
    }

    if !upgrades {
        let mut named = BTreeSet::new();
        let mut dependents = None;
        for group in needed(stanza) {
            if view.satisfied_now(&group) && !view.satisfiable(&group) {
                let (first, written) = &group[0];
                if !named.insert(first.name.clone()) {
                    continue;
                }
                let along = match dependents.get_or_insert_with(|| view.dependents(index)) {
                    d if d.is_empty() => String::new(),
                    d => format!(
                        ", together with {}, which {} it",
                        and_list(d),
                        if d.len() == 1 { "needs" } else { "need" }
                    ),
                };
                let mut v = verdict(
                    Kind::Breaks,
                    format!(
                        "{name} stays at {installed_text}, which needs {written}, and the upgraded system no longer satisfies that: the upgrade either keeps {} back or removes {name}{along}",
                        first.name
                    ),
                );
                v.dependency = Some(view.dependency(&first.name, written));
                out.push(v);
            }
        }
    }

    let finishing = match newer {
        Some(listed) if upgrades => &listed.stanza,
        _ => stanza,
    };
    let mut named = BTreeSet::new();
    for group in needed(finishing) {
        let mut all_obsolete = true;
        let mut first: Option<(&str, &str)> = None;
        for (alternative, written) in &group {
            for satisfier in view.satisfiers(alternative) {
                if !satisfier.installed || lists.offered.contains_key(satisfier.name) {
                    all_obsolete = false;
                }
                first.get_or_insert((satisfier.name, written));
            }
        }
        let Some((obsolete, written)) = first.filter(|_| all_obsolete) else {
            continue;
        };
        if !named.insert(obsolete.to_owned()) {
            continue;
        }
        let mut v = verdict(
            Kind::ObsoleteDependency,
            format!(
                "{name} needs {written}, which after the upgrade only the installed {obsolete} satisfies, and no list of the target offers {obsolete}"
            ),
        );
        v.dependency = Some(view.dependency(obsolete, written));
        out.push(v);
    }
    out
}

/// Why moving the installed package at `index` to `listed` is blocked in
/// the view, if it is: the first unsatisfiable `Pre-Depends`, then
/// `Depends`, group, or else the first package of the view (by name) that
/// clashes with it.
fn blocked(view: &View<'_, '_>, index: usize, listed: &Listed) -> Option<(Reason, Dependency)> {
    for group in needed(&listed.stanza) {
        if !view.satisfiable(&group) {
            let (first, written) = &group[0];
            return Some((Reason::Unavailable, view.dependency(&first.name, written)));
        }
    }
    let own = declared(&listed.stanza);
    let name = view.package(index).name();
    for (&other_name, &other) in &view.by_name {
        if other_name == name {
            continue;
        }
        let theirs = view.offer(other);
        let declaration = own
            .iter()
            .find(|(a, _)| a.satisfied_by(&theirs))
            .map(|(_, written)| written.clone())
            .or_else(|| {
                view.conflicts(other)
                    .into_iter()
                    .find(|(a, _)| a.satisfied_by(&listed.offer()))
                    .map(|(_, written)| written)
            });
        if let Some(written) = declaration {
            return Some((Reason::Conflict, view.dependency(other_name, &written)));
        }
    }
    None
}
