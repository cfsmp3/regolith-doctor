//! Downloaded binary versions and the local apt priority policy.

use std::collections::BTreeMap;

use crate::apt_pin::{Archive, DefaultRelease, Pin};
use crate::apt_preferences::{Priority, Record};
use crate::apt_release::{self, Release};
use crate::apt_state::{self, LISTS_DIR};
use crate::dpkg::{self, Package};
use crate::rootfs::{FsError, RootFs};
use crate::sources::Entry;
use crate::version::Version;

/// An enabled source pairing. Pairs retain their apt reading order.
pub struct Repository {
    /// Source URI as configured.
    pub uri: String,
    /// Suite as configured.
    pub suite: String,
    /// The downloaded release header, when present.
    pub release: Option<Release>,
    host: String,
}

/// One component and architecture of a repository.
pub struct Index {
    /// The position of this index's repository in the catalogue.
    pub repository: usize,
    component: String,
    architecture: String,
    path: String,
    optional: bool,
    native_path: Option<String>,
}

struct Offer {
    index: usize,
    source: String,
}

/// A version merged across indices and the installed status entry.
pub struct Available {
    /// Version as spelled in the package lists or status file.
    pub text: String,
    version: Version,
    offers: Vec<Offer>,
    installed_source: Option<String>,
}

impl Available {
    /// The repositories offering this version, in apt source order.
    pub fn repositories<'a>(&'a self, catalog: &'a Catalog) -> impl Iterator<Item = usize> + 'a {
        self.offers
            .iter()
            .map(|offer| catalog.indices[offer.index].repository)
    }

    fn matches(&self, name: &str, pin: &Pin, catalog: &Catalog, require_release: bool) -> bool {
        self.offers.iter().any(|offer| {
            let archive = catalog.archive(&catalog.indices[offer.index]);
            (!require_release || archive.release.is_some())
                && pin.matches_package(name, &offer.source)
                && pin.matches_version(&self.text, Some(archive))
        }) || (!require_release
            && self.installed_source.as_deref().is_some_and(|source| {
                pin.matches_package(name, source) && pin.matches_version(&self.text, None)
            }))
    }
}

/// All versions of a binary package name.
#[derive(Default)]
pub struct Versions {
    versions: BTreeMap<String, Available>,
    installed: Option<String>,
}

impl Versions {
    /// Every distinct version of this package.
    pub fn all(&self) -> impl Iterator<Item = &Available> {
        self.versions.values()
    }

    fn entry(&mut self, text: &str) -> Option<&mut Available> {
        use std::collections::btree_map::Entry;
        match self.versions.entry(text.to_owned()) {
            Entry::Occupied(entry) => Some(entry.into_mut()),
            Entry::Vacant(entry) => Some(entry.insert(Available {
                version: Version::parse(text).ok()?,
                text: text.to_owned(),
                offers: Vec::new(),
                installed_source: None,
            })),
        }
    }
}

/// Enabled archives, their available packages and the installed versions.
pub struct Catalog {
    /// Enabled repositories in apt source order.
    pub repositories: Vec<Repository>,
    /// Components and architectures of the enabled repositories.
    pub indices: Vec<Index>,
    /// Versions indexed by binary package name.
    pub packages: BTreeMap<String, Versions>,
    /// Whether all enabled combinations have a native uncompressed list.
    pub complete: bool,
}

fn host(uri: &str) -> &str {
    let Some((_, address)) = uri.split_once("://") else {
        return "";
    };
    let authority = address.split('/').next().unwrap_or_default();
    let authority = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    if let Some(ipv6) = authority.strip_prefix('[') {
        return ipv6.split(']').next().unwrap_or_default();
    }
    authority.split(':').next().unwrap_or_default()
}

fn source(package: &Package) -> String {
    package
        .field("Source")
        .and_then(|text| text.split_whitespace().next())
        .unwrap_or(&package.name)
        .to_owned()
}

impl Catalog {
    /// Read release headers, preserving apt's source order and selected architectures.
    pub fn read(
        fs: &RootFs,
        entries: &[Entry],
        native: Option<&str>,
        dir: &str,
    ) -> Result<Self, FsError> {
        let mut catalog = Self {
            repositories: Vec::new(),
            indices: Vec::new(),
            packages: BTreeMap::new(),
            complete: native.is_some(),
        };
        for entry in entries
            .iter()
            .filter(|entry| entry.is_enabled() && entry.options.malformed.is_none())
        {
            let architectures: Vec<_> = entry.options.arch.as_ref().map_or_else(
                || native.into_iter().collect(),
                |arch| arch.value.iter().map(String::as_str).collect(),
            );
            for combination in entry.deb_combinations() {
                let uri = combination.uri;
                let suite = combination.suite;
                let repository = catalog.repositories.len();
                catalog.repositories.push(Repository {
                    uri: uri.to_owned(),
                    suite: suite.to_owned(),
                    host: host(uri).to_owned(),
                    release: apt_release::read(fs, dir, uri, suite)?,
                });
                for component in &entry.components.value {
                    let path = |arch| {
                        apt_release::index_path(
                            dir,
                            &apt_state::list_path(uri, suite, component, arch),
                        )
                    };
                    for &architecture in architectures.iter().filter(|&&arch| arch != "all") {
                        catalog.indices.push(Index {
                            repository,
                            component: component.clone(),
                            architecture: architecture.to_owned(),
                            path: path(architecture),
                            optional: false,
                            native_path: native.filter(|&native| native != architecture).map(path),
                        });
                    }
                    catalog.indices.push(Index {
                        repository,
                        component: component.clone(),
                        architecture: "all".to_owned(),
                        path: path("all"),
                        optional: !architectures.contains(&"all"),
                        native_path: native.map(path),
                    });
                }
            }
        }
        Ok(catalog)
    }

    /// The pin-matching attributes of an index.
    pub fn archive<'a>(&'a self, index: &'a Index) -> Archive<'a> {
        let repo = &self.repositories[index.repository];
        Archive {
            release: repo.release.as_ref(),
            host: &repo.host,
            component: &index.component,
            architecture: &index.architecture,
        }
    }

    /// Read each configured index, plus its optional architecture-independent index.
    pub fn read_versions(&mut self, fs: &RootFs, installed: &[Package]) -> Result<(), FsError> {
        let mut primary_present = false;
        for (index, entry) in self.indices.iter().enumerate() {
            if let Some(path) = &entry.native_path {
                self.complete &= fs.kind(path)? == crate::rootfs::FileKind::File;
            }
            let content = fs.read_to_string(&entry.path)?;
            if entry.architecture != "all" {
                primary_present |= content.is_some();
                if entry.native_path.is_none() {
                    self.complete &= content.is_some();
                }
            } else {
                let include = primary_present || !entry.optional;
                primary_present = false;
                if !include {
                    continue;
                }
            }
            for package in content.as_deref().into_iter().flat_map(dpkg::stanzas) {
                let Some(text) = package.version.as_deref() else {
                    continue;
                };
                let versions = self.packages.entry(package.name.clone()).or_default();
                if let Some(version) = versions.entry(text) {
                    version.offers.push(Offer {
                        index,
                        source: source(&package),
                    });
                }
            }
        }
        for package in installed.iter().filter(|package| package.is_installed()) {
            let Some(text) = package.version.as_deref() else {
                continue;
            };
            let versions = self.packages.entry(package.name.clone()).or_default();
            if let Some(version) = versions.entry(text) {
                version.installed_source = Some(source(package));
                versions.installed = Some(text.to_owned());
            }
        }
        Ok(())
    }

    /// Whether a pin covers an offered version in a present archive.
    pub fn covers(&self, pin: &Pin) -> bool {
        self.packages.iter().any(|(name, versions)| {
            versions
                .all()
                .any(|version| version.matches(name, pin, self, true))
        })
    }

    /// Whether any downloaded archive carries the binary package.
    pub fn offers(&self, name: &str) -> bool {
        self.packages
            .get(name)
            .is_some_and(|versions| versions.all().any(|version| !version.offers.is_empty()))
    }
}

/// Compute apt's state-directory override relative to its parent directories.
pub fn lists_dir(config: &crate::apt_conf::AptConfig) -> String {
    let path = |key: &[&str], default: &str| {
        config
            .get(key)
            .map_or(default.to_owned(), |a| a.value.clone())
    };
    let root = path(&["Dir"], "/");
    let state = path(&["Dir", "State"], "var/lib/apt");
    let lists = path(&["Dir", "State", "lists"], "lists");
    if root == "/" && state == "var/lib/apt" && lists == "lists" {
        return LISTS_DIR.to_owned();
    }
    let mut result = std::path::PathBuf::from("/");
    for part in [root, state, lists] {
        result.push(part);
    }
    result.to_string_lossy().into_owned()
}

/// Why a priority applies. Record indices refer to preference reading order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    /// The archive's unpinned priority.
    File,
    /// The dpkg status file.
    Status,
    /// The configured target release.
    DefaultRelease,
    /// A matching default pin.
    General(usize),
    /// A matching version-specific pin.
    Specific(usize),
}

/// Effective priority and its provenance.
#[derive(Clone, Copy)]
pub struct Rank {
    /// The effective numeric priority.
    pub priority: i16,
    /// The file or setting that supplied the priority.
    pub reason: Reason,
}

impl Rank {
    fn new(priority: i16, reason: Reason) -> Self {
        Self { priority, reason }
    }

    /// The preference record that supplied this priority, if any.
    pub fn record(self) -> Option<usize> {
        match self.reason {
            Reason::General(index) | Reason::Specific(index) => Some(index),
            _ => None,
        }
    }
}

/// The priorities for one configuration over a fixed set of downloaded lists.
pub struct Policy<'a> {
    catalog: &'a Catalog,
    files: Vec<Rank>,
    specific: Vec<(usize, &'a Pin, Priority)>,
}

fn base_priority(release: Option<&Release>) -> i16 {
    match release {
        Some(release) if release.not_automatic => {
            if release.but_automatic_upgrades {
                100
            } else {
                1
            }
        }
        _ => 500,
    }
}

impl<'a> Policy<'a> {
    /// Build the archive priorities and retain the specific pins in apt order.
    pub fn new(
        catalog: &'a Catalog,
        default: Option<&DefaultRelease>,
        records: &'a [Record],
        pins: &'a [Pin],
    ) -> Self {
        let pins: Vec<_> = pins.iter().zip(records).enumerate().collect();
        let files = catalog
            .indices
            .iter()
            .map(|index| {
                let archive = catalog.archive(index);
                let mut rank = if default.is_some_and(|default| {
                    archive
                        .release
                        .is_some_and(|release| default.matches(release))
                }) {
                    Rank::new(990, Reason::DefaultRelease)
                } else {
                    Rank::new(base_priority(archive.release), Reason::File)
                };
                for &(index, (pin, record)) in &pins {
                    if pin.is_general()
                        && pin.matches_archive(archive)
                        && (rank.reason == Reason::File || record.priority == Priority::Never)
                    {
                        rank = Rank::new(record.priority.number(), Reason::General(index));
                        if record.priority == Priority::Never {
                            break;
                        }
                    }
                }
                rank
            })
            .collect();
        let specific = pins
            .into_iter()
            .filter(|(_, (pin, _))| !pin.is_general())
            .map(|(index, (pin, record))| (index, pin, record.priority))
            .collect();
        Self {
            catalog,
            files,
            specific,
        }
    }

    /// Compute the effective priority for one merged version.
    pub fn rank(&self, name: &str, version: &Available) -> Rank {
        for &(index, pin, priority) in &self.specific {
            if version.matches(name, pin, self.catalog, false) {
                return Rank::new(priority.number(), Reason::Specific(index));
            }
        }
        let mut best = Rank::new(i16::MIN, Reason::File);
        for offer in &version.offers {
            let rank = self.files[offer.index];
            if rank.priority > best.priority
                || best.reason == Reason::File && rank.priority == best.priority
            {
                best = rank;
            }
        }
        if version.installed_source.is_some() && best.priority < 100 {
            best = Rank::new(100, Reason::Status);
        }
        best
    }

    /// The best eligible version. If this is empty, apt keeps the installed version.
    pub fn candidate(&self, name: &str, versions: &'a Versions) -> Option<(&'a Available, Rank)> {
        let installed = versions
            .installed
            .as_ref()
            .and_then(|text| versions.versions.get(text));
        versions
            .all()
            .filter_map(|version| {
                let rank = self.rank(name, version);
                (rank.priority > 0
                    && (rank.priority >= 1000
                        || installed.is_none_or(|installed| version.version >= installed.version)))
                .then_some((version, rank))
            })
            .max_by(|(left, lrank), (right, rrank)| {
                lrank
                    .priority
                    .cmp(&rrank.priority)
                    .then_with(|| left.version.cmp(&right.version))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apt_preferences::Preferences;

    fn catalog() -> Catalog {
        let releases = [
            ("stable", false, false),
            ("backports", true, true),
            ("experimental", true, false),
        ];
        Catalog {
            repositories: releases
                .into_iter()
                .map(
                    |(suite, not_automatic, but_automatic_upgrades)| Repository {
                        uri: format!("https://example.org/{suite}"),
                        suite: suite.into(),
                        host: "example.org".into(),
                        release: Some(Release {
                            suite: Some(suite.into()),
                            not_automatic,
                            but_automatic_upgrades,
                            ..Release::default()
                        }),
                    },
                )
                .collect(),
            indices: releases
                .into_iter()
                .enumerate()
                .map(|(repository, _)| Index {
                    repository,
                    component: "main".into(),
                    architecture: "amd64".into(),
                    path: String::new(),
                    optional: false,
                    native_path: None,
                })
                .collect(),
            packages: BTreeMap::new(),
            complete: true,
        }
    }

    #[test]
    fn first_default_then_never_and_first_specific() {
        let catalog = catalog();
        let default = DefaultRelease::new("BACK*");
        assert!(
            default.valid(
                catalog
                    .repositories
                    .iter()
                    .filter_map(|repo| repo.release.as_ref())
            )
        );
        assert!(DefaultRelease::new("now").valid([]));
        assert!(DefaultRelease::new("a=stable").valid([]));
        assert!(!DefaultRelease::new("missing").valid([]));
        let baseline = Policy::new(&catalog, None, &[], &[]);
        assert_eq!(
            baseline
                .files
                .iter()
                .map(|rank| rank.priority)
                .collect::<Vec<_>>(),
            [500, 100, 1]
        );
        let mut prefs = Preferences::default();
        prefs.add_file("/prefs", "Package: *\nPin: release backports\nPin-Priority: 80\n\nPackage: *\nPin: release stable\nPin-Priority: 30\n\nPackage: *\nPin: release stable\nPin-Priority: 40\n\nPackage: *\nPin: release stable\nPin-Priority: never\n\nPackage: pkg\nPin: release stable\nPin-Priority: 600\n\nPackage: pkg\nPin: release stable\nPin-Priority: 900\n");
        let pins: Vec<_> = prefs.records.iter().map(Pin::new).collect();
        let policy = Policy::new(&catalog, Some(&default), &prefs.records, &pins);
        assert_eq!(
            policy
                .files
                .iter()
                .map(|rank| rank.priority)
                .collect::<Vec<_>>(),
            [i16::MIN, 990, 1]
        );
        let mut versions = Versions::default();
        let version = versions.entry("1").unwrap();
        version.offers.push(Offer {
            index: 0,
            source: "pkg".into(),
        });
        assert_eq!(policy.rank("pkg", version).reason, Reason::Specific(4));
        assert_eq!(policy.rank("pkg", version).priority, 600);
        assert_eq!(
            Policy::new(&catalog, None, &prefs.records[..3], &pins[..3]).files[0].priority,
            30
        );
    }

    #[test]
    fn candidates_use_priority_then_debian_version_order_and_allow_only_pinned_downgrades() {
        let catalog = catalog();
        let mut versions = Versions {
            installed: Some("2".into()),
            ..Versions::default()
        };
        versions.entry("2").unwrap().installed_source = Some("pkg".into());
        for text in ["1", "3", "10"] {
            versions.entry(text).unwrap().offers.push(Offer {
                index: 0,
                source: "pkg".into(),
            });
        }
        let baseline = Policy::new(&catalog, None, &[], &[]);
        let (candidate, rank) = baseline.candidate("pkg", &versions).unwrap();
        assert_eq!(candidate.text, "10");
        assert_eq!(rank.record(), None);
        for (priority, expected) in [(999, "2"), (1000, "1")] {
            let mut prefs = Preferences::default();
            prefs.add_file("/prefs", &format!("Package: pkg\nPin: version 1\nPin-Priority: {priority}\n\nPackage: pkg\nPin: version /[0-9]/\nPin-Priority: -1\n\nPackage: pkg\nPin: version 2\nPin-Priority: 100"));
            let pins: Vec<_> = prefs.records.iter().map(Pin::new).collect();
            let policy = Policy::new(&catalog, None, &prefs.records, &pins);
            match expected {
                "2" => assert!(policy.candidate("pkg", &versions).is_none()),
                _ => assert_eq!(policy.candidate("pkg", &versions).unwrap().0.text, expected),
            }
        }
    }

    #[test]
    fn foreign_and_independent_lists_are_read_but_the_native_list_is_required() {
        use crate::{apt_conf, sources, testutil::TempTree};

        let tree = TempTree::new();
        let uri = "https://user@[2001:db8::1]:8443/debian";
        tree.file(
            "/etc/apt/sources.list",
            format!("deb [arch=arm64,all] {uri} stable main\n"),
        )
        .file(
            "/etc/apt/apt.conf",
            "Dir \"/apt-root\";\nDir::State \"state\";\nDir::State::lists \"indices/\";\n",
        );
        let fs = RootFs::new(tree.root()).unwrap();
        let dir = lists_dir(&apt_conf::read(&fs).unwrap());
        assert_eq!(dir, "/apt-root/state/indices/");
        let list = |arch| {
            apt_release::index_path(&dir, &apt_state::list_path(uri, "stable", "main", arch))
        };
        tree.file(&list("arm64"), "Package: foreign\nVersion: 2\nSource: binaries (1)\n")
            .file(&list("all"), "Package: shared\nVersion: 1\n\nPackage: missing-version\n\nPackage: malformed\nVersion: broken\n");
        let sources = sources::read_live(&fs).unwrap();
        let mut catalog = Catalog::read(&fs, &sources, Some("amd64"), &dir).unwrap();
        let installed = dpkg::parse_status(
            "Package: local\nStatus: install ok installed\nVersion: 3\nSource: sources (2)\n\nPackage: incomplete\nStatus: install ok installed\n\nPackage: invalid\nStatus: install ok installed\nVersion: bad\n",
        );
        catalog.read_versions(&fs, &installed).unwrap();
        assert_eq!(catalog.archive(&catalog.indices[0]).host, "2001:db8::1");
        assert!(!catalog.complete);
        assert!(catalog.offers("foreign"));
        assert!(catalog.offers("shared"));
        for name in [
            "missing-version",
            "malformed",
            "local",
            "incomplete",
            "invalid",
        ] {
            assert!(!catalog.offers(name), "{name}");
        }

        let mut prefs = Preferences::default();
        prefs.add_file(
            "/prefs",
            "Package: src:SOURCE*\nPin: version 3\nPin-Priority: 600\n\nPackage: src:BINA*\nPin: version 2\nPin-Priority: 700\n",
        );
        let pins: Vec<_> = prefs.records.iter().map(Pin::new).collect();
        assert!(!catalog.covers(&pins[1]));
        let policy = Policy::new(&catalog, None, &prefs.records, &pins);
        for (name, priority, index) in [("local", 600, 0), ("foreign", 700, 1)] {
            let (_, rank) = policy.candidate(name, &catalog.packages[name]).unwrap();
            assert_eq!(rank.priority, priority);
            assert_eq!(rank.reason, Reason::Specific(index));
        }

        tree.file(&list("amd64"), "Package: native\nVersion: 1\n");
        let mut catalog = Catalog::read(&fs, &sources, Some("amd64"), &dir).unwrap();
        catalog.read_versions(&fs, &installed).unwrap();
        assert!(catalog.complete);
        assert!(!catalog.offers("native"));
    }

    #[test]
    fn an_optional_independent_list_cannot_stand_in_for_the_primary_list() {
        use crate::{sources, testutil::TempTree};

        let tree = TempTree::new();
        let uri = "file:/srv/debian";
        tree.file("/etc/apt/sources.list", format!("deb {uri} stable main\n"))
            .file(
                &apt_state::list_path(uri, "stable", "main", "all"),
                "Package: shared\nVersion: 1\n",
            );
        let fs = RootFs::new(tree.root()).unwrap();
        let sources = sources::read_live(&fs).unwrap();
        let mut catalog = Catalog::read(&fs, &sources, Some("amd64"), LISTS_DIR).unwrap();
        assert_eq!(catalog.archive(&catalog.indices[0]).host, "");
        catalog.read_versions(&fs, &[]).unwrap();
        assert!(!catalog.complete);
        assert!(!catalog.offers("shared"));
    }

    #[test]
    fn a_zero_rank_is_ineligible_even_without_an_installed_version() {
        let catalog = catalog();
        let mut versions = Versions::default();
        versions.entry("1").unwrap().offers.push(Offer {
            index: 0,
            source: "pkg".into(),
        });
        let mut prefs = Preferences::default();
        prefs.add_file("/prefs", "Package: pkg\nPin: version 1\nPin-Priority: 1");
        let pins: Vec<_> = prefs.records.iter().map(Pin::new).collect();
        let policy = Policy::new(&catalog, None, &prefs.records, &pins);
        assert_eq!(policy.candidate("pkg", &versions).unwrap().0.text, "1");

        // A parsed preference cannot introduce zero, but the policy still rejects it.
        prefs.records[0].priority = Priority::Number(0);
        let policy = Policy::new(&catalog, None, &prefs.records, &pins);
        assert!(policy.candidate("pkg", &versions).is_none());
    }
}
