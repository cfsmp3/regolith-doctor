//! The installed set: which packages are installed, what each one
//! provides, which installed packages satisfy a dependency, and which files
//! each one owns and where they are on disk.
//!
//! Packages of a foreign architecture (neither the native one nor `all`)
//! never satisfy a dependency.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use crate::dpkg::{self, Diversions, Package};
use crate::os_release;
use crate::relation::{Alternative, Offer};
use crate::rootfs::{FileKind, FsError, RootFs};
use crate::rpmdb::{self, RpmPackage};
use crate::version::Version;

/// The package manager that keeps the root's installed set.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PackageSystem {
    /// dpkg and apt: Ubuntu, Debian and their derivatives, and any system
    /// that is not in the Fedora family.
    Dpkg,
    /// rpm and dnf: Fedora and the systems whose os-release `ID` or
    /// `ID_LIKE` names `fedora`.
    Rpm,
}

impl PackageSystem {
    /// The root's package system, from its os-release file; dpkg when
    /// there is none.
    pub fn of(fs: &RootFs) -> Result<PackageSystem, FsError> {
        let fedora = os_release::read(fs)?
            .is_some_and(|osr| osr.id() == "fedora" || osr.id_like().iter().any(|d| d == "fedora"));
        Ok(if fedora {
            PackageSystem::Rpm
        } else {
            PackageSystem::Dpkg
        })
    }

    /// `dpkg` or `rpm`.
    pub fn as_str(self) -> &'static str {
        match self {
            PackageSystem::Dpkg => "dpkg",
            PackageSystem::Rpm => "rpm",
        }
    }
}

/// The root's package database: dpkg's status file, or on an rpm system
/// ([`PackageSystem::of`]) rpm's database, each package in the shape of a
/// status stanza ([`Package::from_rpm`]). `None` when the root has none.
pub fn read_database(fs: &RootFs) -> Result<Option<Vec<Package>>, FsError> {
    match PackageSystem::of(fs)? {
        PackageSystem::Dpkg => dpkg::read_status(fs),
        PackageSystem::Rpm => Ok(rpm_database(fs)?.map(|(_, packages)| packages.as_ref().clone())),
    }
}

/// The packages of rpm's database as rpm records them, whatever the
/// root's package system; `None` when the root has no rpm database.
pub fn rpm_packages(fs: &RootFs) -> Result<Option<Arc<Vec<RpmPackage>>>, FsError> {
    Ok(rpm_database(fs)?.map(|(packages, _)| packages))
}

/// What identifies one state of an rpm database: the files' places on
/// the host and their modification times.
type RpmKey = (std::path::PathBuf, Option<SystemTime>, Option<SystemTime>);

/// An rpm database's packages, as rpm records them and as status stanzas.
type RpmSets = (Arc<Vec<RpmPackage>>, Arc<Vec<Package>>);

/// How many rpm databases the cache keeps: `compare` reads two roots in one
/// run, and tests read many temporary roots at once.
const RPM_CACHE_ENTRIES: usize = 4;

/// The rpm database, parsed once per run: every check that asks which
/// packages are installed reads it, and parsing a desktop's database (tens
/// of MiB) takes a tenth of a second. It is read again when the database
/// or its write-ahead log has changed since. Each database keeps its own
/// entry, so reading another root (`compare`'s second root, or another
/// test) does not throw this one's away; the least recently used of
/// [`RPM_CACHE_ENTRIES`] entries makes room for a new one.
fn rpm_database(fs: &RootFs) -> Result<Option<RpmSets>, FsError> {
    static CACHE: Mutex<Vec<(RpmKey, RpmSets)>> = Mutex::new(Vec::new());
    let Some(path) = rpmdb::locate(fs)? else {
        return Ok(None);
    };
    let modified = |p: &str| -> Result<Option<SystemTime>, FsError> {
        Ok(fs.stat(p)?.and_then(|s| s.modified))
    };
    let Some(database) = fs.stat(path)?.filter(|stat| stat.kind == FileKind::File) else {
        return Ok(None);
    };
    let key = (
        fs.host_path(path)?,
        database.modified,
        modified(&format!("{path}-wal"))?,
    );
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if key.1.is_some() {
        if let Some(at) = cache.iter().position(|(cached, _)| *cached == key) {
            let entry = cache.remove(at);
            let sets = entry.1.clone();
            cache.push(entry);
            return Ok(Some(sets));
        }
    }
    let Some(packages) = rpmdb::read(fs)? else {
        return Ok(None);
    };
    let stanzas = Arc::new(packages.iter().map(Package::from_rpm).collect::<Vec<_>>());
    let sets = (Arc::new(packages), stanzas);
    // A changed database replaces its own older entry.
    cache.retain(|(cached, _)| cached.0 != key.0);
    if cache.len() >= RPM_CACHE_ENTRIES {
        cache.remove(0);
    }
    cache.push((key, sets.clone()));
    Ok(Some(sets))
}

/// One installed package.
#[derive(Debug, Clone)]
pub struct Installed<'a> {
    /// Its stanza in the status file.
    pub stanza: &'a Package,
    /// Its version; `None` when `Version:` is absent or invalid.
    pub version: Option<Version>,
    /// Its `Provides`.
    pub provides: Vec<Alternative>,
    /// Whether it belongs to a foreign architecture.
    pub foreign: bool,
}

impl Installed<'_> {
    /// The package name.
    pub fn name(&self) -> &str {
        &self.stanza.name
    }

    /// What the package offers to dependencies at its installed version.
    pub fn offer(&self) -> Offer<'_> {
        Offer {
            name: self.name(),
            version: self.version.as_ref(),
            provides: &self.provides,
        }
    }
}

/// The installed packages of a status file.
#[derive(Debug, Clone)]
pub struct InstalledSet<'a> {
    packages: Vec<Installed<'a>>,
    /// Native packages by name.
    by_name: BTreeMap<&'a str, usize>,
    /// Native packages by the names they provide.
    providers: BTreeMap<String, Vec<usize>>,
}

impl<'a> InstalledSet<'a> {
    /// The installed packages among `packages`, in status-file order: those
    /// [`Package::is_present`] accepts, as apt counts them.
    pub fn new(packages: &'a [Package]) -> Self {
        let native = dpkg::native_architecture(packages);
        let packages: Vec<Installed<'a>> = packages
            .iter()
            .filter(|p| p.is_present())
            .map(|stanza| Installed {
                stanza,
                version: stanza.parsed_version(),
                provides: stanza.provides(),
                foreign: match (native, stanza.architecture.as_deref()) {
                    (Some(native), Some(arch)) => arch != native && arch != "all",
                    _ => false,
                },
            })
            .collect();
        let mut by_name = BTreeMap::new();
        let mut providers: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        for (index, package) in packages.iter().enumerate() {
            if package.foreign {
                continue;
            }
            by_name.entry(package.stanza.name.as_str()).or_insert(index);
            for provided in &package.provides {
                let list = providers.entry(provided.name.clone()).or_default();
                if !list.contains(&index) {
                    list.push(index);
                }
            }
        }
        InstalledSet {
            packages,
            by_name,
            providers,
        }
    }

    /// Every installed package, foreign ones included, in status-file order.
    pub fn packages(&self) -> &[Installed<'a>] {
        &self.packages
    }

    /// Indexes of the native packages that could satisfy an alternative by
    /// name or by `Provides`, without looking at versions.
    fn candidates(&self, alternative: &Alternative) -> BTreeSet<usize> {
        let mut out: BTreeSet<usize> = self
            .providers
            .get(&alternative.name)
            .into_iter()
            .flatten()
            .copied()
            .collect();
        out.extend(self.by_name.get(alternative.name.as_str()));
        out
    }

    /// Indexes of the installed packages that satisfy an alternative at
    /// their installed version, in status-file order.
    pub fn satisfiers(&self, alternative: &Alternative) -> Vec<usize> {
        self.candidates(alternative)
            .into_iter()
            .filter(|&i| alternative.satisfied_by(&self.packages[i].offer()))
            .collect()
    }

    /// Reads the diversions and the file list of every installed package
    /// `wanted` accepts; the other packages are taken to own no files.
    pub fn files<'s>(
        &'s self,
        fs: &'s RootFs,
        wanted: impl Fn(&Installed<'a>) -> bool,
    ) -> Result<OwnedFiles<'s, 'a>, FsError> {
        let mut lists = Vec::with_capacity(self.packages.len());
        for package in &self.packages {
            let list = if wanted(package) {
                dpkg::read_file_list(fs, package.stanza)?.unwrap_or_default()
            } else {
                Vec::new()
            };
            lists.push(non_directories(list));
        }
        Ok(OwnedFiles {
            set: self,
            fs,
            lists,
            diversions: dpkg::read_diversions(fs)?,
        })
    }
}

/// The entries of a file list that are not directories by the list's own
/// structure: dpkg lists every directory leading to a file, so an entry
/// that another entry lies below is a directory.
fn non_directories(list: Vec<String>) -> Vec<String> {
    let sorted: BTreeSet<&str> = list.iter().map(String::as_str).collect();
    let is_directory = |path: &str| {
        let prefix = format!("{}/", path.trim_end_matches('/'));
        path == "/."
            || sorted
                .range(prefix.as_str()..)
                .next()
                .is_some_and(|next| next.starts_with(&prefix))
    };
    let mut seen = BTreeSet::new();
    list.iter()
        .filter(|path| !is_directory(path) && seen.insert(path.as_str()))
        .cloned()
        .collect()
}

/// Where a package's file is on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OnDisk {
    /// The path the file is at, after diversions; the listed path when no
    /// diversion applies to its owner.
    pub path: String,
    /// What that path resolves to under the root.
    pub kind: FileKind,
}

/// The files each installed package owns, read from the file lists.
#[derive(Debug, Clone)]
pub struct OwnedFiles<'s, 'a> {
    set: &'s InstalledSet<'a>,
    fs: &'s RootFs,
    lists: Vec<Vec<String>>,
    diversions: Diversions,
}

impl OwnedFiles<'_, '_> {
    /// The non-directory paths of the file list of
    /// `InstalledSet::packages()[index]`, in list order.
    pub fn of(&self, index: usize) -> &[String] {
        &self.lists[index]
    }

    /// The diversions database.
    pub fn diversions(&self) -> &Diversions {
        &self.diversions
    }

    /// Every non-directory path that more than one installed package lists,
    /// with the indexes of those packages, sorted by path.
    pub fn shared(&self) -> BTreeMap<&str, Vec<usize>> {
        let mut owners: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
        for (index, list) in self.lists.iter().enumerate() {
            for path in list {
                owners.entry(path.as_str()).or_default().push(index);
            }
        }
        owners.retain(|_, owners| owners.len() > 1);
        owners
    }

    /// Where the file `path` of `InstalledSet::packages()[index]` is: the
    /// path after diversions, resolved through the root's links.
    pub fn locate(&self, index: usize, path: &str) -> Result<OnDisk, FsError> {
        let owner = self.set.packages[index].name();
        let path = self.diversions.locate(path, owner).to_owned();
        let kind = self.fs.recorded_kind(&path)?;
        Ok(OnDisk { path, kind })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::relation;
    use crate::testutil::TempTree;

    const STATUS: &str = "\
Package: dpkg
Status: install ok installed
Architecture: amd64
Version: 1.23.7

Package: prov
Status: install ok installed
Architecture: all
Version: 1.0
Provides: virt, versioned (= 2.5)

Package: old
Status: deinstall ok config-files
Architecture: amd64
Config-Version: 1.0

Package: foreign
Status: install ok installed
Architecture: i386
Version: 1.0
Provides: virt

Package: broken
Status: install ok installed
Architecture: amd64
Version: not-a-version

Package: halfway
Status: install ok half-configured
Architecture: amd64
Version: 2.0
";

    fn alternative(text: &str) -> Alternative {
        relation::parse_flat(text).remove(0)
    }

    #[test]
    fn satisfiers_by_name_provides_and_version() {
        let packages = dpkg::parse_status(STATUS);
        let set = InstalledSet::new(&packages);
        let names = |text: &str| -> Vec<&str> {
            set.satisfiers(&alternative(text))
                .into_iter()
                .map(|i| set.packages()[i].name())
                .collect()
        };
        assert_eq!(set.packages().len(), 5);
        assert_eq!(names("halfway (>= 2)"), ["halfway"]);
        assert_eq!(names("virt"), ["prov"]);
        assert_eq!(names("versioned (>= 2)"), ["prov"]);
        assert!(names("virt (>= 1)").is_empty());
        assert!(names("old").is_empty());
        assert!(names("foreign").is_empty());
        assert_eq!(names("broken"), ["broken"]);
        assert!(names("broken (>= 0)").is_empty());
        assert_eq!(names("dpkg:any (>= 1.20)"), ["dpkg"]);
        assert!(!set.by_name.contains_key("foreign"));
    }

    #[test]
    fn a_name_provided_twice_by_one_package_is_listed_once() {
        let packages = dpkg::parse_status(
            "Package: dup\nStatus: install ok installed\nArchitecture: amd64\nVersion: 1\nProvides: same, same (= 1)\n",
        );
        let set = InstalledSet::new(&packages);
        assert_eq!(set.providers["same"], [0]);
        assert_eq!(set.satisfiers(&alternative("same")), [0]);
    }

    #[test]
    fn file_lists_diversions_and_disk() {
        let packages = dpkg::parse_status(STATUS);
        let set = InstalledSet::new(&packages);
        let tree = TempTree::new();
        tree.file(
            "/var/lib/dpkg/info/prov.list",
            "/.\n/usr\n/usr/bin\n/usr/bin/tool\n/usr/share/empty\n",
        )
        .file(
            "/var/lib/dpkg/info/dpkg.list",
            "/.\n/usr\n/usr/bin\n/usr/bin/tool\n",
        )
        .file(
            "/var/lib/dpkg/diversions",
            "/usr/bin/tool\n/usr/bin/tool.distrib\ndpkg\n",
        )
        .file("/usr/bin/tool.distrib", "x")
        .dir("/usr/share/empty");
        let fs = RootFs::new(tree.root()).unwrap();
        let files = set.files(&fs, |_| true).unwrap();
        let prov = set.by_name["prov"];
        let dpkg = set.by_name["dpkg"];
        assert_eq!(files.of(prov), ["/usr/bin/tool", "/usr/share/empty"]);
        let only_prov = set.files(&fs, |p| p.name() == "prov").unwrap();
        assert!(only_prov.of(dpkg).is_empty() && only_prov.shared().is_empty());
        assert_eq!(
            files.shared().into_iter().collect::<Vec<_>>(),
            [("/usr/bin/tool", vec![dpkg, prov])]
        );
        assert_eq!(
            files.locate(prov, "/usr/bin/tool").unwrap(),
            OnDisk {
                path: "/usr/bin/tool.distrib".into(),
                kind: FileKind::File
            }
        );
        let own = files.locate(dpkg, "/usr/bin/tool").unwrap();
        assert_eq!(own.path, "/usr/bin/tool");
        assert_eq!(own.kind, FileKind::Missing);
        assert_eq!(
            files.locate(prov, "/usr/share/empty").unwrap().kind,
            FileKind::Dir
        );
    }

    #[test]
    fn package_system_comes_from_os_release() {
        let tree = TempTree::new();
        let fs = RootFs::new(tree.root()).unwrap();
        assert_eq!(PackageSystem::of(&fs).unwrap(), PackageSystem::Dpkg);
        tree.file("/etc/os-release", "ID=fedora\nVERSION_ID=44\n");
        assert_eq!(PackageSystem::of(&fs).unwrap(), PackageSystem::Rpm);
        tree.file(
            "/etc/os-release",
            "ID=nobara\nID_LIKE=\"rhel centos fedora\"\n",
        );
        assert_eq!(PackageSystem::of(&fs).unwrap(), PackageSystem::Rpm);
        tree.file("/etc/os-release", "ID=ubuntu\nID_LIKE=debian\n");
        assert_eq!(PackageSystem::of(&fs).unwrap(), PackageSystem::Dpkg);
    }

    #[test]
    fn rpm_systems_read_the_rpm_database() {
        use crate::rpmdb::tests::{database, package};
        let tree = TempTree::new();
        let fs = RootFs::new(tree.root()).unwrap();
        tree.file("/etc/os-release", "ID=fedora\n")
            .file(dpkg::STATUS, STATUS)
            .file(
                rpmdb::PATHS[0],
                database(&[
                    package(
                        "regolith-session-flashback",
                        None,
                        &["/usr/share/xsessions/regolith-x11.desktop"],
                    ),
                    package("i3", Some(1), &["/usr/bin/i3", "/usr/share/doc/i3/README"]),
                ]),
            );
        // dpkg's status file on a Fedora system is not its package database.
        let packages = read_database(&fs).unwrap().unwrap();
        let names: Vec<&str> = packages.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["regolith-session-flashback", "i3"]);
        let i3 = &packages[1];
        assert!(i3.is_installed() && i3.is_present());
        assert_eq!(i3.version.as_deref(), Some("1:1.2-3.fc44"));
        assert_eq!(i3.line, 0);
        let set = InstalledSet::new(&packages);
        assert_eq!(
            set.satisfiers(&alternative("virtual-thing"))
                .into_iter()
                .map(|i| set.packages()[i].name())
                .collect::<Vec<_>>(),
            ["regolith-session-flashback", "i3"]
        );
        assert_eq!(set.satisfiers(&alternative("i3 (= 1:1.2-3.fc44)")).len(), 1);
        tree.file("/usr/bin/i3", "x");
        let files = set.files(&fs, |_| true).unwrap();
        assert_eq!(files.of(1), ["/usr/bin/i3"]);
        assert_eq!(files.locate(1, "/usr/bin/i3").unwrap().kind, FileKind::File);
        assert_eq!(
            dpkg::read_file_list(&fs, i3).unwrap().unwrap(),
            ["/usr/bin/i3"]
        );
        // Without the database, an rpm system has no package database.
        std::fs::remove_file(tree.path(rpmdb::PATHS[0])).unwrap();
        assert_eq!(read_database(&fs).unwrap(), None);
        // On a dpkg system, the status file.
        tree.file("/etc/os-release", "ID=debian\n");
        assert_eq!(read_database(&fs).unwrap().unwrap().len(), 6);
    }

    #[test]
    fn rpm_database_reads_are_cached_until_the_database_changes() {
        use crate::rpmdb::tests::{database, package};
        let tree = TempTree::new();
        let fs = RootFs::new(tree.root()).unwrap();
        assert_eq!(PackageSystem::Rpm.as_str(), "rpm");
        assert_eq!(PackageSystem::Dpkg.as_str(), "dpkg");
        tree.file("/etc/os-release", "ID=fedora\n")
            .file(rpmdb::PATHS[0], database(&[package("first", None, &[])]));
        // Tests running at the same time read other databases through the
        // same cache, so one of several back-to-back pairs must hit it.
        let cached = (0..20).any(|_| {
            let first = rpm_packages(&fs).unwrap().unwrap();
            let again = rpm_packages(&fs).unwrap().unwrap();
            Arc::ptr_eq(&first, &again)
        });
        assert!(cached, "a second read comes from the cache");
        // A database path that is not a file: no database.
        std::fs::remove_file(tree.path(rpmdb::PATHS[0])).unwrap();
        tree.dir(rpmdb::PATHS[0]);
        assert!(rpm_packages(&fs).unwrap().is_none());
    }

    #[test]
    fn rpm_database_cache_rejects_a_directory_with_the_same_mtime() {
        use crate::rpmdb::tests::{database, package};
        let tree = TempTree::new();
        let fs = RootFs::new(tree.root()).unwrap();
        let path = tree.path(rpmdb::PATHS[0]);
        tree.file(rpmdb::PATHS[0], database(&[package("first", None, &[])]));
        let modified = std::fs::metadata(&path).unwrap().modified().unwrap();
        let cached = rpm_packages(&fs).unwrap().unwrap();
        assert_eq!(cached.len(), 1);

        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        std::fs::File::open(&path)
            .unwrap()
            .set_modified(modified)
            .unwrap();
        assert_eq!(
            std::fs::metadata(&path).unwrap().modified().unwrap(),
            modified
        );
        assert!(rpm_packages(&fs).unwrap().is_none());
    }
}
