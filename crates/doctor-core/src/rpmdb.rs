//! rpm's database under the root: the installed packages of Fedora and
//! its relatives, read from `rpmdb.sqlite` without running rpm.
//!
//! Each row of the database's `Packages` table holds one installed
//! package's header: an index of tagged entries followed by their data,
//! as `headerExport` writes it (no lead, no magic). The doctor reads the
//! name, epoch, version, release, architecture, vendor, the source rpm it
//! was built from, install time, what the package provides, requires,
//! recommends and supplements, and the files it installed; [`read_files`]
//! adds, for the packages a caller picks, what rpm recorded of each file
//! (flags, mode, owner, group, digest, link target), which `rpm -V`
//! compares with the disk. Each
//! package also carries its requires, provides, conflicts and obsoletes
//! with their flags and versions ([`Dependencies`]), which
//! [`rpmdep`](crate::rpmdep) matches the way dnf does.

use std::cmp::Ordering;
use std::io;

use crate::rootfs::{FsError, RootFs};
use crate::sqlite::{self, Database};

/// Where rpm keeps the database: `%_dbpath` on Fedora since release 36,
/// then the older location (a link to the first on current systems).
pub const PATHS: [&str; 2] = [
    "/usr/lib/sysimage/rpm/rpmdb.sqlite",
    "/var/lib/rpm/rpmdb.sqlite",
];

const TAG_NAME: u32 = 1000;
const TAG_VERSION: u32 = 1001;
const TAG_RELEASE: u32 = 1002;
const TAG_EPOCH: u32 = 1003;
const TAG_INSTALLTIME: u32 = 1008;
const TAG_VENDOR: u32 = 1011;
const TAG_FILEMODES: u32 = 1030;
const TAG_FILESTATES: u32 = 1029;
const TAG_FILEDIGESTS: u32 = 1035;
const TAG_FILELINKTOS: u32 = 1036;
const TAG_FILEFLAGS: u32 = 1037;
const TAG_FILEUSERNAME: u32 = 1039;
const TAG_FILEGROUPNAME: u32 = 1040;
const TAG_ARCH: u32 = 1022;
const TAG_SOURCERPM: u32 = 1044;
const TAG_PROVIDENAME: u32 = 1047;
const TAG_REQUIREFLAGS: u32 = 1048;
const TAG_REQUIRENAME: u32 = 1049;
const TAG_REQUIREVERSION: u32 = 1050;
const TAG_CONFLICTFLAGS: u32 = 1053;
const TAG_CONFLICTNAME: u32 = 1054;
const TAG_CONFLICTVERSION: u32 = 1055;
const TAG_OBSOLETENAME: u32 = 1090;
const TAG_PROVIDEFLAGS: u32 = 1112;
const TAG_PROVIDEVERSION: u32 = 1113;
const TAG_OBSOLETEFLAGS: u32 = 1114;
const TAG_OBSOLETEVERSION: u32 = 1115;
const TAG_DIRINDEXES: u32 = 1116;
const TAG_BASENAMES: u32 = 1117;
const TAG_DIRNAMES: u32 = 1118;
const TAG_RECOMMENDNAME: u32 = 5046;
const TAG_SUPPLEMENTNAME: u32 = 5052;
const TAG_FILEDIGESTALGO: u32 = 5011;

const TYPE_CHAR: u32 = 1;
const TYPE_INT8: u32 = 2;
const TYPE_INT16: u32 = 3;
const TYPE_INT32: u32 = 4;
const TYPE_STRING: u32 = 6;
const TYPE_STRING_ARRAY: u32 = 8;
const TYPE_I18NSTRING: u32 = 9;

/// `RPMSENSE_EQUAL` without `RPMSENSE_LESS` or `RPMSENSE_GREATER`.
const SENSE_MASK: i64 = 0x0e;
const SENSE_EQUAL: i64 = 0x08;

/// File states of files the package did not put on disk:
/// `RPMFILE_STATE_NOTINSTALLED`, `_NETSHARED` and `_WRONGCOLOR`.
const STATES_NOT_ON_DISK: [i64; 3] = [2, 3, 4];

/// `RPMFILE_CONFIG`: a configuration file (`%config`).
pub const FILE_CONFIG: u32 = 1 << 0;
/// `RPMFILE_MISSINGOK`: a file that may be missing (`%config(missingok)`).
pub const FILE_MISSINGOK: u32 = 1 << 3;
/// `RPMFILE_GHOST`: a file the package owns but does not ship (`%ghost`).
pub const FILE_GHOST: u32 = 1 << 6;

/// `RPMSENSE_LESS`: the dependency's version bound includes older versions.
pub const SENSE_LESS: u32 = 1 << 1;
/// `RPMSENSE_GREATER`: … newer versions.
pub const SENSE_GREATER: u32 = 1 << 2;
/// `RPMSENSE_EQUAL`: … the version itself.
pub const SENSE_EQ: u32 = 1 << 3;
/// `RPMSENSE_POSTTRANS`: needed by the `%posttrans` scriptlet.
pub const SENSE_POSTTRANS: u32 = 1 << 5;
/// `RPMSENSE_PRETRANS`: needed by the `%pretrans` scriptlet.
pub const SENSE_PRETRANS: u32 = 1 << 7;
/// `RPMSENSE_INTERP`: the interpreter of a scriptlet.
pub const SENSE_INTERP: u32 = 1 << 8;
/// `RPMSENSE_SCRIPT_PRE`: needed by `%pre`.
pub const SENSE_PRE: u32 = 1 << 9;
/// `RPMSENSE_SCRIPT_POST`: needed by `%post`.
pub const SENSE_POST: u32 = 1 << 10;
/// `RPMSENSE_SCRIPT_PREUN`: needed by `%preun`.
pub const SENSE_PREUN: u32 = 1 << 11;
/// `RPMSENSE_SCRIPT_POSTUN`: needed by `%postun`.
pub const SENSE_POSTUN: u32 = 1 << 12;
/// `RPMSENSE_PREUNTRANS`: needed by `%preuntrans`.
pub const SENSE_PREUNTRANS: u32 = 1 << 20;
/// `RPMSENSE_POSTUNTRANS`: needed by `%postuntrans`.
pub const SENSE_POSTUNTRANS: u32 = 1 << 21;
/// `RPMSENSE_RPMLIB`: a feature of rpm itself (`rpmlib(…)`).
pub const SENSE_RPMLIB: u32 = 1 << 24;
/// `RPMSENSE_META`: a dependency of the installed package as a whole
/// (`Requires(meta)`).
pub const SENSE_META: u32 = 1 << 29;

/// The scriptlet contexts that make a requirement needed only while the
/// package is installed.
const INSTALL_CONTEXTS: u32 = SENSE_PRE | SENSE_POST | SENSE_PRETRANS | SENSE_POSTTRANS;
/// The contexts that keep a requirement needed after installation.
const INSTALLED_CONTEXTS: u32 =
    SENSE_PREUN | SENSE_POSTUN | SENSE_PREUNTRANS | SENSE_POSTUNTRANS | SENSE_META;

/// One dependency entry of a header: a name (a package or capability
/// name, a path, or a rich dependency such as `(a or b)`), its
/// `RPMSENSE_*` flags and its version, `[epoch:]version[-release]` or
/// empty.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dependency {
    /// The name as written.
    pub name: String,
    /// `RPMSENSE_*` flags: the comparison and the context.
    pub flags: u32,
    /// The version as written; empty when there is none.
    pub version: String,
}

impl Dependency {
    /// The comparison: `<`, `<=`, `=`, `>=` or `>`; `None` when the entry
    /// has no version or no comparison.
    pub fn operator(&self) -> Option<&'static str> {
        if self.version.is_empty() {
            return None;
        }
        operator(self.flags)
    }

    /// The entry as rpm prints it: `<name> <op> <version>`, or the name
    /// alone when it has no version (a rich dependency included).
    pub fn text(&self) -> String {
        match self.operator() {
            Some(op) => format!("{} {op} {}", self.name, self.version),
            None => self.name.clone(),
        }
    }

    /// Whether it is a rich dependency: a parenthesised expression.
    pub fn is_rich(&self) -> bool {
        self.name.starts_with('(')
    }

    /// Whether it is one of rpm's own features (`rpmlib(…)`).
    pub fn is_rpmlib(&self) -> bool {
        self.flags & SENSE_RPMLIB != 0
    }

    /// Whether a requirement is needed only while the package is
    /// installed: one of its contexts is a `%pre`, `%post`, `%pretrans` or
    /// `%posttrans` scriptlet and none keeps it needed afterwards
    /// (`%preun`, `%postun`, `%preuntrans`, `%postuntrans` or `meta`).
    /// `interp` plays no part.
    pub fn install_time_only(&self) -> bool {
        self.flags & INSTALL_CONTEXTS != 0 && self.flags & INSTALLED_CONTEXTS == 0
    }
}

/// The comparison of `RPMSENSE_*` flags: `<`, `<=`, `=`, `>=` or `>`;
/// `None` without one (or with both `<` and `>`).
pub fn operator(flags: u32) -> Option<&'static str> {
    let less = flags & SENSE_LESS != 0;
    let greater = flags & SENSE_GREATER != 0;
    let equal = flags & SENSE_EQ != 0;
    match (less, greater, equal) {
        (true, false, false) => Some("<"),
        (true, false, true) => Some("<="),
        (false, false, true) => Some("="),
        (false, true, true) => Some(">="),
        (false, true, false) => Some(">"),
        _ => None,
    }
}

/// A package's dependency entries with their flags and versions, in
/// header order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Dependencies {
    /// `Requires`, every entry (rpm's own features and scriptlet
    /// contexts included: see [`Dependency::is_rpmlib`] and
    /// [`Dependency::install_time_only`]).
    pub requires: Vec<Dependency>,
    /// `Provides`, the package's own `name = [epoch:]version-release`
    /// included.
    pub provides: Vec<Dependency>,
    /// `Conflicts`.
    pub conflicts: Vec<Dependency>,
    /// `Obsoletes`.
    pub obsoletes: Vec<Dependency>,
}

/// One installed package.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RpmPackage {
    /// `Name`.
    pub name: String,
    /// `Epoch`, when the header has one.
    pub epoch: Option<u32>,
    /// `Version`.
    pub version: String,
    /// `Release`.
    pub release: String,
    /// `Arch`; `None` for packages without one, such as `gpg-pubkey`.
    pub arch: Option<String>,
    /// `Vendor`, when the header has one: COPR writes `Fedora Copr -
    /// group @<group>` (or `- user <user>`) there.
    pub vendor: Option<String>,
    /// `SourceRPM`, the file name of the source package it was built from
    /// (`mesa-26.3.2-3.fc44.src.rpm`), when the header has one: imported
    /// signing keys and packages put together by hand have none.
    pub source_rpm: Option<String>,
    /// When rpm installed it, in seconds since the Unix epoch.
    pub install_time: Option<i64>,
    /// What it provides: names, with the version of an `=` provide.
    pub provides: Vec<(String, Option<String>)>,
    /// What it requires, as written (a name, a path or a rich
    /// dependency), without versions; rpm's own `rpmlib(…)` features are
    /// left out.
    pub requires: Vec<String>,
    /// What it recommends, as written, without versions.
    pub recommends: Vec<String>,
    /// What it supplements, as written, without versions.
    pub supplements: Vec<String>,
    /// The paths of the files it put on disk, directories left out.
    pub files: Vec<String>,
    /// Its requires, provides, conflicts and obsoletes with their flags
    /// and versions.
    pub dependencies: Dependencies,
}

impl RpmPackage {
    /// `[epoch:]version-release`.
    pub fn evr(&self) -> String {
        match self.epoch {
            Some(epoch) => format!("{epoch}:{}-{}", self.version, self.release),
            None => format!("{}-{}", self.version, self.release),
        }
    }

    /// The name of the source package it was built from: [`Self::source_rpm`]
    /// without its `-<version>-<release>.src.rpm` (or `.nosrc.rpm`) tail.
    /// `None` without a source rpm; a file name that does not end that way
    /// is its own source name.
    pub fn source_name(&self) -> Option<&str> {
        let file = self.source_rpm.as_deref()?;
        let Some(stem) = file
            .strip_suffix(".src.rpm")
            .or_else(|| file.strip_suffix(".nosrc.rpm"))
        else {
            return Some(file);
        };
        let name = stem
            .rsplit_once('-')
            .and_then(|(rest, _release)| rest.rsplit_once('-'))
            .map(|(name, _version)| name)
            .filter(|name| !name.is_empty());
        Some(name.unwrap_or(stem))
    }

    /// `name.arch`, as dnf names an installed package in its state files;
    /// the name alone without an architecture.
    pub fn name_arch(&self) -> String {
        match &self.arch {
            Some(arch) => format!("{}.{arch}", self.name),
            None => self.name.clone(),
        }
    }
}

/// rpm's order between two version (or release) texts, as `rpmvercmp`
/// computes it: the texts are cut into runs of digits and runs of ASCII
/// letters, anything else separating them; digit runs compare as numbers
/// and beat letter runs; `~` sorts before everything, even the end of the
/// text, and `^` after the end of the text but before anything else.
pub fn vercmp(a: &str, b: &str) -> Ordering {
    if a == b {
        return Ordering::Equal;
    }
    let separator = |c: u8| !c.is_ascii_alphanumeric() && c != b'~' && c != b'^';
    let (mut one, mut two) = (a.as_bytes(), b.as_bytes());
    while !one.is_empty() || !two.is_empty() {
        while one.first().is_some_and(|&c| separator(c)) {
            one = &one[1..];
        }
        while two.first().is_some_and(|&c| separator(c)) {
            two = &two[1..];
        }
        let (x, y) = (one.first().copied(), two.first().copied());
        if x == Some(b'~') || y == Some(b'~') {
            if x != Some(b'~') {
                return Ordering::Greater;
            }
            if y != Some(b'~') {
                return Ordering::Less;
            }
            (one, two) = (&one[1..], &two[1..]);
            continue;
        }
        if x == Some(b'^') || y == Some(b'^') {
            match (x, y) {
                (None, _) => return Ordering::Less,
                (_, None) => return Ordering::Greater,
                (Some(x), _) if x != b'^' => return Ordering::Greater,
                (_, Some(y)) if y != b'^' => return Ordering::Less,
                _ => {}
            }
            (one, two) = (&one[1..], &two[1..]);
            continue;
        }
        let (Some(x), Some(_)) = (x, y) else {
            break;
        };
        let numeric = x.is_ascii_digit();
        let class = |c: &u8| {
            if numeric {
                c.is_ascii_digit()
            } else {
                c.is_ascii_alphabetic()
            }
        };
        let run = |s: &[u8]| s.iter().take_while(|c| class(c)).count();
        let (n, m) = (run(one), run(two));
        // A digit run against a letter run: the digits are newer.
        if m == 0 {
            return if numeric {
                Ordering::Greater
            } else {
                Ordering::Less
            };
        }
        let (mut p, mut q) = (&one[..n], &two[..m]);
        if numeric {
            while p.first() == Some(&b'0') {
                p = &p[1..];
            }
            while q.first() == Some(&b'0') {
                q = &q[1..];
            }
            match p.len().cmp(&q.len()) {
                Ordering::Equal => {}
                longer => return longer,
            }
        }
        match p.cmp(q) {
            Ordering::Equal => {}
            other => return other,
        }
        (one, two) = (&one[n..], &two[m..]);
    }
    match (one.is_empty(), two.is_empty()) {
        (true, true) => Ordering::Equal,
        (true, false) => Ordering::Less,
        _ => Ordering::Greater,
    }
}

/// rpm's order between two `[epoch:]version-release` texts as
/// [`RpmPackage::evr`] writes them: by epoch (none counting as 0), then
/// version, then release, each with [`vercmp`].
pub fn evrcmp(a: &str, b: &str) -> Ordering {
    fn split(evr: &str) -> (u64, &str, &str) {
        let (epoch, rest) = match evr.split_once(':') {
            Some((epoch, rest)) if epoch.bytes().all(|c| c.is_ascii_digit()) => {
                (epoch.parse().unwrap_or(0), rest)
            }
            _ => (0, evr),
        };
        let (version, release) = rest.rsplit_once('-').unwrap_or((rest, ""));
        (epoch, version, release)
    }
    let ((e1, v1, r1), (e2, v2, r2)) = (split(a), split(b));
    e1.cmp(&e2)
        .then_with(|| vercmp(v1, v2))
        .then_with(|| vercmp(r1, r2))
}

/// The digest algorithm of a package's file digests (`FILEDIGESTALGO`,
/// OpenPGP hash numbers; MD5 when the header does not say).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DigestAlgo {
    /// MD5 (1), rpm's default before 4.6.
    Md5,
    /// SHA-256 (8), Fedora's.
    Sha256,
    /// Any other algorithm, by its number; the doctor cannot compute it.
    Other(i64),
}

/// What rpm recorded of one file of a package.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RpmFile {
    /// The path.
    pub path: String,
    /// `st_mode`: the file type and the permission bits.
    pub mode: u32,
    /// `RPMFILE_*` flags ([`FILE_CONFIG`], [`FILE_MISSINGOK`],
    /// [`FILE_GHOST`] …).
    pub flags: u32,
    /// The digest of a regular file's contents, in lower-case hex; empty
    /// for anything else.
    pub digest: String,
    /// Where a symbolic link points; empty for anything else.
    pub link: String,
    /// `RPMFILE_STATE_*`: 0 normal, 1 replaced by another package's file,
    /// 2 not installed (`--excludedocs`, `%_install_langs`), 3 netshared,
    /// 4 of the wrong colour (the other architecture of a multilib pair).
    pub state: i64,
    /// The owner's user name; empty when the header has none.
    pub user: String,
    /// The owner's group name; empty when the header has none.
    pub group: String,
}

impl RpmFile {
    /// Whether rpm recorded a directory.
    pub fn is_dir(&self) -> bool {
        self.mode & 0o170_000 == 0o040_000
    }

    /// Whether it is a `%ghost` file.
    pub fn is_ghost(&self) -> bool {
        self.flags & FILE_GHOST != 0
    }

    /// Whether rpm recorded a regular file.
    pub fn is_regular(&self) -> bool {
        self.mode & 0o170_000 == 0o100_000
    }

    /// Whether rpm recorded a symbolic link.
    pub fn is_link(&self) -> bool {
        self.mode & 0o170_000 == 0o120_000
    }

    /// Whether it is a `%config` file.
    pub fn is_config(&self) -> bool {
        self.flags & FILE_CONFIG != 0
    }
}

/// One entry of a header's data: its type and the bytes from its offset
/// to the end of the data store.
struct Entry<'a> {
    kind: u32,
    count: usize,
    data: &'a [u8],
}

impl Entry<'_> {
    fn strings(&self) -> Vec<String> {
        if !matches!(self.kind, TYPE_STRING | TYPE_STRING_ARRAY | TYPE_I18NSTRING) {
            return Vec::new();
        }
        self.data
            .split(|&b| b == 0)
            .take(self.count)
            .map(|s| String::from_utf8_lossy(s).into_owned())
            .collect()
    }

    fn string(&self) -> Option<String> {
        self.strings().into_iter().next()
    }

    fn integers(&self) -> Vec<i64> {
        let width = match self.kind {
            TYPE_CHAR | TYPE_INT8 => 1,
            TYPE_INT16 => 2,
            TYPE_INT32 => 4,
            _ => return Vec::new(),
        };
        self.data
            .chunks_exact(width)
            .take(self.count)
            .map(|c| match width {
                1 => i64::from(c[0] as i8),
                2 => i64::from(i16::from_be_bytes([c[0], c[1]])),
                _ => i64::from(i32::from_be_bytes([c[0], c[1], c[2], c[3]])),
            })
            .collect()
    }
}

/// A header blob's index and data store.
struct Header<'a> {
    blob: &'a [u8],
    index_len: usize,
    data: &'a [u8],
}

impl<'a> Header<'a> {
    fn new(blob: &'a [u8]) -> Option<Header<'a>> {
        let word = |at: usize| -> Option<u32> {
            Some(u32::from_be_bytes(blob.get(at..at + 4)?.try_into().ok()?))
        };
        let index_len = word(0)? as usize;
        let data_len = word(4)? as usize;
        let store = 8usize.checked_add(index_len.checked_mul(16)?)?;
        let data = blob.get(store..store.checked_add(data_len)?)?;
        Some(Header {
            blob,
            index_len,
            data,
        })
    }

    fn word(&self, at: usize) -> Option<u32> {
        Some(u32::from_be_bytes(
            self.blob.get(at..at + 4)?.try_into().ok()?,
        ))
    }

    fn entry(&self, tag: u32) -> Option<Entry<'a>> {
        (0..self.index_len).find_map(|i| {
            let at = 8 + 16 * i;
            if self.word(at)? != tag {
                return None;
            }
            let offset = self.word(at + 8)? as usize;
            Some(Entry {
                kind: self.word(at + 4)?,
                count: self.word(at + 12)? as usize,
                data: self.data.get(offset..)?,
            })
        })
    }

    fn strings(&self, tag: u32) -> Vec<String> {
        self.entry(tag).map(|e| e.strings()).unwrap_or_default()
    }

    fn integers(&self, tag: u32) -> Vec<i64> {
        self.entry(tag).map(|e| e.integers()).unwrap_or_default()
    }

    fn string(&self, tag: u32) -> Option<String> {
        self.entry(tag).and_then(|e| e.string())
    }

    /// The dependency entries of a (name, flags, version) tag triple, in
    /// header order. A missing flag reads as 0, a missing version as
    /// empty.
    fn dependencies(&self, names: u32, flags: u32, versions: u32) -> Vec<Dependency> {
        let flags = self.integers(flags);
        let versions = self.strings(versions);
        self.strings(names)
            .into_iter()
            .enumerate()
            .map(|(i, name)| Dependency {
                name,
                flags: flags.get(i).map_or(0, |&f| f as u32),
                version: versions.get(i).cloned().unwrap_or_default(),
            })
            .collect()
    }

    /// The full paths of the header's files, in header order.
    fn paths(&self) -> Vec<Option<String>> {
        let dirs = self.strings(TAG_DIRNAMES);
        let dir_index = self.integers(TAG_DIRINDEXES);
        self.strings(TAG_BASENAMES)
            .into_iter()
            .enumerate()
            .map(|(i, base)| {
                let dir = dirs.get(usize::try_from(*dir_index.get(i)?).ok()?)?;
                Some(format!("{dir}{base}"))
            })
            .collect()
    }
}

/// The package a header blob describes; `None` when the blob is not a
/// header or has no name.
pub fn parse_header(blob: &[u8]) -> Option<RpmPackage> {
    let header = Header::new(blob)?;
    let name = header.string(TAG_NAME)?;
    let provide_versions = header.strings(TAG_PROVIDEVERSION);
    let provide_flags = header.integers(TAG_PROVIDEFLAGS);
    let provides = header
        .strings(TAG_PROVIDENAME)
        .into_iter()
        .enumerate()
        .map(|(i, provided)| {
            let exact = provide_flags
                .get(i)
                .is_some_and(|f| f & SENSE_MASK == SENSE_EQUAL);
            let version = provide_versions
                .get(i)
                .filter(|v| exact && !v.is_empty())
                .cloned();
            (provided, version)
        })
        .collect();

    let modes = header.integers(TAG_FILEMODES);
    let states = header.integers(TAG_FILESTATES);
    let files = header
        .paths()
        .into_iter()
        .enumerate()
        .filter(|(i, _)| {
            let directory = modes.get(*i).is_some_and(|m| m & 0o170000 == 0o040000);
            let absent = states
                .get(*i)
                .is_some_and(|s| STATES_NOT_ON_DISK.contains(s));
            !directory && !absent
        })
        .filter_map(|(_, path)| path)
        .collect();

    Some(RpmPackage {
        name,
        epoch: header
            .integers(TAG_EPOCH)
            .first()
            .and_then(|&e| u32::try_from(e).ok()),
        version: header.string(TAG_VERSION).unwrap_or_default(),
        release: header.string(TAG_RELEASE).unwrap_or_default(),
        arch: header.string(TAG_ARCH),
        vendor: header.string(TAG_VENDOR).filter(|v| !v.is_empty()),
        source_rpm: header
            .string(TAG_SOURCERPM)
            .filter(|s| !s.is_empty() && s != "(none)"),
        install_time: header.integers(TAG_INSTALLTIME).first().copied(),
        provides,
        requires: header
            .strings(TAG_REQUIRENAME)
            .into_iter()
            .filter(|r| !r.starts_with("rpmlib("))
            .collect(),
        recommends: header.strings(TAG_RECOMMENDNAME),
        supplements: header.strings(TAG_SUPPLEMENTNAME),
        files,
        dependencies: Dependencies {
            requires: header.dependencies(TAG_REQUIRENAME, TAG_REQUIREFLAGS, TAG_REQUIREVERSION),
            provides: header.dependencies(TAG_PROVIDENAME, TAG_PROVIDEFLAGS, TAG_PROVIDEVERSION),
            conflicts: header.dependencies(
                TAG_CONFLICTNAME,
                TAG_CONFLICTFLAGS,
                TAG_CONFLICTVERSION,
            ),
            obsoletes: header.dependencies(
                TAG_OBSOLETENAME,
                TAG_OBSOLETEFLAGS,
                TAG_OBSOLETEVERSION,
            ),
        },
    })
}

/// What rpm recorded of every file of a header, and the algorithm of its
/// digests; `None` when the blob is not a header.
pub fn parse_files(blob: &[u8]) -> Option<(DigestAlgo, Vec<RpmFile>)> {
    let header = Header::new(blob)?;
    let algo = match header.integers(TAG_FILEDIGESTALGO).first() {
        None | Some(1) => DigestAlgo::Md5,
        Some(8) => DigestAlgo::Sha256,
        Some(&other) => DigestAlgo::Other(other),
    };
    let modes = header.integers(TAG_FILEMODES);
    let flags = header.integers(TAG_FILEFLAGS);
    let states = header.integers(TAG_FILESTATES);
    let digests = header.strings(TAG_FILEDIGESTS);
    let links = header.strings(TAG_FILELINKTOS);
    let users = header.strings(TAG_FILEUSERNAME);
    let groups = header.strings(TAG_FILEGROUPNAME);
    let files = header
        .paths()
        .into_iter()
        .enumerate()
        .filter_map(|(i, path)| {
            Some(RpmFile {
                path: path?,
                // FILEMODES is an unsigned 16-bit value read as signed.
                mode: modes.get(i).map_or(0, |&m| (m as u32) & 0xffff),
                flags: flags.get(i).map_or(0, |&f| f as u32),
                digest: digests
                    .get(i)
                    .map(|d| d.to_ascii_lowercase())
                    .unwrap_or_default(),
                link: links.get(i).cloned().unwrap_or_default(),
                state: states.get(i).copied().unwrap_or(0),
                user: users.get(i).cloned().unwrap_or_default(),
                group: groups.get(i).cloned().unwrap_or_default(),
            })
        })
        .collect();
    Some((algo, files))
}

/// The installed packages of an opened database, in the order rpm
/// installed them (the `Packages` table's rowid order).
pub fn packages(db: &Database) -> Result<Vec<RpmPackage>, sqlite::Error> {
    Ok(db
        .table("Packages")?
        .iter()
        .filter_map(|row| row.values.get(1)?.as_bytes().and_then(parse_header))
        .collect())
}

/// The path of the database under the root, when there is one.
pub fn locate(fs: &RootFs) -> Result<Option<&'static str>, FsError> {
    for path in PATHS {
        if fs.exists(path)? {
            return Ok(Some(path));
        }
    }
    Ok(None)
}

/// The opened database; `None` when the root has none. A database that
/// is not valid is an error.
fn open(fs: &RootFs) -> Result<Option<(&'static str, Database)>, FsError> {
    let Some(path) = locate(fs)? else {
        return Ok(None);
    };
    let Some(main) = fs.read(path)? else {
        return Ok(None);
    };
    let wal = fs.read(format!("{path}-wal"))?;
    let db = Database::open(main, wal).map_err(|e| invalid(path, e))?;
    Ok(Some((path, db)))
}

fn invalid(path: &str, e: sqlite::Error) -> FsError {
    FsError::Io {
        path: path.into(),
        source: io::Error::new(io::ErrorKind::InvalidData, e.to_string()),
    }
}

/// The installed packages; `None` when the root has no rpm database. A
/// database that is not valid is an error.
pub fn read(fs: &RootFs) -> Result<Option<Vec<RpmPackage>>, FsError> {
    let Some((path, db)) = open(fs)? else {
        return Ok(None);
    };
    packages(&db).map(Some).map_err(|e| invalid(path, e))
}

/// The packages `wanted` accepts, each with what rpm recorded of its
/// files ([`parse_files`]), in database order; empty when the root has no
/// rpm database. Reading the file details of every package would hold a
/// desktop's whole database in memory, so callers pick the few they
/// judge.
pub fn read_files(
    fs: &RootFs,
    wanted: impl Fn(&RpmPackage) -> bool,
) -> Result<Vec<(RpmPackage, DigestAlgo, Vec<RpmFile>)>, FsError> {
    let Some((path, db)) = open(fs)? else {
        return Ok(Vec::new());
    };
    let rows = db.table("Packages").map_err(|e| invalid(path, e))?;
    Ok(rows
        .iter()
        .filter_map(|row| {
            let blob = row.values.get(1)?.as_bytes()?;
            let package = parse_header(blob).filter(&wanted)?;
            let (algo, files) = parse_files(blob)?;
            Some((package, algo, files))
        })
        .collect())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::sqlite::Value;
    use crate::sqlite::tests::Builder;
    use crate::testutil::TempTree;

    /// A header blob with the given entries (tag, type, count, data).
    pub(crate) fn header(entries: &[(u32, u32, usize, Vec<u8>)]) -> Vec<u8> {
        let mut index = Vec::new();
        let mut data = Vec::new();
        for (tag, kind, count, bytes) in entries {
            if *kind == TYPE_INT32 {
                while data.len() % 4 != 0 {
                    data.push(0);
                }
            }
            if *kind == TYPE_INT16 {
                while data.len() % 2 != 0 {
                    data.push(0);
                }
            }
            index.extend(tag.to_be_bytes());
            index.extend(kind.to_be_bytes());
            index.extend((data.len() as u32).to_be_bytes());
            index.extend((*count as u32).to_be_bytes());
            data.extend(bytes);
        }
        let mut out = Vec::new();
        out.extend(((index.len() / 16) as u32).to_be_bytes());
        out.extend((data.len() as u32).to_be_bytes());
        out.extend(index);
        out.extend(data);
        out
    }

    fn string(s: &str) -> (u32, usize, Vec<u8>) {
        let mut b = s.as_bytes().to_vec();
        b.push(0);
        (TYPE_STRING, 1, b)
    }

    fn strings(list: &[&str]) -> (u32, usize, Vec<u8>) {
        let mut b = Vec::new();
        for s in list {
            b.extend(s.as_bytes());
            b.push(0);
        }
        (TYPE_STRING_ARRAY, list.len(), b)
    }

    fn int32(list: &[i32]) -> (u32, usize, Vec<u8>) {
        (
            TYPE_INT32,
            list.len(),
            list.iter().flat_map(|n| n.to_be_bytes()).collect(),
        )
    }

    fn int16(list: &[u16]) -> (u32, usize, Vec<u8>) {
        (
            TYPE_INT16,
            list.len(),
            list.iter().flat_map(|n| n.to_be_bytes()).collect(),
        )
    }

    fn chars(list: &[u8]) -> (u32, usize, Vec<u8>) {
        (TYPE_CHAR, list.len(), list.to_vec())
    }

    fn tagged(tag: u32, (kind, count, data): (u32, usize, Vec<u8>)) -> (u32, u32, usize, Vec<u8>) {
        (tag, kind, count, data)
    }

    /// The header of a package with files under `/usr/bin` and
    /// `/usr/share/<name>`.
    pub(crate) fn package(name: &str, epoch: Option<i32>, files: &[&str]) -> Vec<u8> {
        let mut entries = vec![
            tagged(TAG_NAME, string(name)),
            tagged(TAG_VERSION, string("1.2")),
            tagged(TAG_RELEASE, string("3.fc44")),
            tagged(TAG_ARCH, string("x86_64")),
            tagged(
                TAG_PROVIDENAME,
                strings(&[name, "virtual-thing", "config(x)"]),
            ),
            tagged(TAG_PROVIDEFLAGS, int32(&[8, 0, 12])),
            tagged(TAG_PROVIDEVERSION, strings(&["1.2-3.fc44", "", "1"])),
        ];
        if let Some(e) = epoch {
            entries.push(tagged(TAG_EPOCH, int32(&[e])));
        }
        if !files.is_empty() {
            let mut dirs: Vec<String> = Vec::new();
            let mut index = Vec::new();
            let mut bases = Vec::new();
            for f in files {
                let (dir, base) = f.rsplit_once('/').unwrap();
                let dir = format!("{dir}/");
                let i = dirs.iter().position(|d| *d == dir).unwrap_or_else(|| {
                    dirs.push(dir.clone());
                    dirs.len() - 1
                });
                index.push(i as i32);
                bases.push(base);
            }
            let dir_refs: Vec<&str> = dirs.iter().map(String::as_str).collect();
            let modes: Vec<u16> = files
                .iter()
                .map(|f| {
                    if f.ends_with(".d") {
                        0o040755
                    } else {
                        0o100644
                    }
                })
                .collect();
            let states: Vec<u8> = files
                .iter()
                .map(|f| if f.contains("/doc/") { 2 } else { 0 })
                .collect();
            entries.push(tagged(TAG_BASENAMES, strings(&bases)));
            entries.push(tagged(TAG_DIRNAMES, strings(&dir_refs)));
            entries.push(tagged(TAG_DIRINDEXES, int32(&index)));
            entries.push(tagged(TAG_FILEMODES, int16(&modes)));
            entries.push(tagged(TAG_FILESTATES, chars(&states)));
        }
        header(&entries)
    }

    /// An `rpmdb.sqlite` holding the headers, in order.
    pub(crate) fn database(headers: &[Vec<u8>]) -> Vec<u8> {
        let mut b = Builder::new(4096);
        let rows: Vec<(i64, Vec<Value>)> = headers
            .iter()
            .enumerate()
            .map(|(i, h)| (i as i64 + 1, vec![Value::Null, Value::Blob(h.clone())]))
            .collect();
        let root = b.table(&rows, 3);
        b.finish(&[("Packages", root)])
    }

    #[test]
    fn header_fields_provides_and_files() {
        let blob = package(
            "regolith-session-common",
            Some(2),
            &[
                "/usr/bin/regolith-session",
                "/usr/share/regolith/conf.d",
                "/usr/share/doc/x/README",
                "/usr/share/regolith/a",
            ],
        );
        let p = parse_header(&blob).unwrap();
        assert_eq!(p.name, "regolith-session-common");
        assert_eq!(p.evr(), "2:1.2-3.fc44");
        assert_eq!(p.arch.as_deref(), Some("x86_64"));
        assert_eq!(
            p.provides,
            vec![
                (
                    "regolith-session-common".to_owned(),
                    Some("1.2-3.fc44".to_owned())
                ),
                ("virtual-thing".to_owned(), None),
                ("config(x)".to_owned(), None),
            ]
        );
        assert_eq!(
            p.files,
            ["/usr/bin/regolith-session", "/usr/share/regolith/a"]
        );
        assert_eq!(parse_header(&blob[..20]), None);
        assert_eq!(parse_header(b""), None);
    }

    #[test]
    fn source_rpm_and_its_name() {
        let mut entries = vec![
            tagged(TAG_NAME, string("mesa-dri-drivers")),
            tagged(TAG_VERSION, string("26.3.2")),
            tagged(TAG_RELEASE, string("3.fc44")),
            tagged(TAG_SOURCERPM, string("mesa-26.3.2-3.fc44.src.rpm")),
        ];
        let p = parse_header(&header(&entries)).unwrap();
        assert_eq!(p.source_rpm.as_deref(), Some("mesa-26.3.2-3.fc44.src.rpm"));
        assert_eq!(p.source_name(), Some("mesa"));
        entries[3] = tagged(TAG_SOURCERPM, string("(none)"));
        let p = parse_header(&header(&entries)).unwrap();
        assert_eq!(p.source_name(), None);
        assert_eq!(p.source_rpm, None);
        entries.truncate(3);
        assert_eq!(parse_header(&header(&entries)).unwrap().source_rpm, None);

        let named = |file: &str| {
            let package = RpmPackage {
                source_rpm: Some(file.to_owned()),
                ..parse_header(&header(&entries)).unwrap()
            };
            package.source_name().map(str::to_owned)
        };
        assert_eq!(
            named("mesa-freeworld-26.3.2-1.fc44.src.rpm").as_deref(),
            Some("mesa-freeworld")
        );
        assert_eq!(
            named("mesa-compat-25.0.7-7.fc44.nosrc.rpm").as_deref(),
            Some("mesa-compat")
        );
        assert_eq!(named("mesa").as_deref(), Some("mesa"));
        assert_eq!(named("1.0-1.src.rpm").as_deref(), Some("1.0-1"));
        assert_eq!(named("-1.0-1.src.rpm").as_deref(), Some("-1.0-1"));
    }

    #[test]
    fn reads_the_database_under_the_root() {
        let tree = TempTree::new();
        let fs = RootFs::new(tree.root()).unwrap();
        assert_eq!(read(&fs).unwrap(), None);
        let db = database(&[
            package("a", None, &["/usr/bin/a"]),
            package("b", None, &[]),
            package("c", Some(1), &["/etc/c.conf"]),
            package("d", None, &["/usr/bin/d"]),
        ]);
        tree.file(PATHS[0], &db);
        let read = read(&fs).unwrap().unwrap();
        let names: Vec<&str> = read.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["a", "b", "c", "d"]);
        assert_eq!(read[2].files, ["/etc/c.conf"]);
        tree.file(PATHS[0], "not a database");
        assert!(super::read(&fs).is_err());
    }

    #[test]
    fn vendor_dependencies_and_file_details() {
        use crate::testutil::{Rpm, RpmFile, rpm_database};
        let mut wm = Rpm::regolith("regolith-wm-config").with_files(vec![
            RpmFile::dir("/etc/regolith/i3"),
            RpmFile::config("/etc/regolith/i3/config", "x\n"),
            RpmFile::regular("/usr/bin/tool", "y"),
            RpmFile::link("/usr/bin/alias", "tool"),
            RpmFile::regular("/usr/share/doc/wm/README", "z").with_state(2),
            RpmFile::regular("/var/lib/wm/state", "").with_flags(FILE_GHOST),
        ]);
        wm.install_time = Some(1_764_900_000);
        wm.requires = vec![
            "regolith-desktop-session".into(),
            "/usr/bin/sh".into(),
            "(a or b)".into(),
        ];
        wm.recommends = vec!["regolith-wm-ftue".into()];
        wm.supplements = vec!["(sway and gtklock)".into()];
        let mut md5 = Rpm::new("old").with_files(vec![RpmFile::regular("/usr/bin/old", "o")]);
        md5.digest_algo = None;
        md5.arch = None;
        let tree = TempTree::new();
        let fs = RootFs::new(tree.root()).unwrap();
        tree.file(PATHS[0], rpm_database(&[wm, Rpm::new("bash"), md5]));
        let read = read(&fs).unwrap().unwrap();
        let wm = &read[0];
        assert_eq!(wm.vendor.as_deref(), Some("Fedora Copr - group @regolith"));
        assert_eq!(wm.install_time, Some(1_764_900_000));
        assert_eq!(wm.name_arch(), "regolith-wm-config.x86_64");
        assert_eq!(read[2].name_arch(), "old");
        // rpm's own features are not dependencies on packages.
        assert_eq!(
            wm.requires,
            ["regolith-desktop-session", "/usr/bin/sh", "(a or b)"]
        );
        assert_eq!(wm.recommends, ["regolith-wm-ftue"]);
        assert_eq!(wm.supplements, ["(sway and gtklock)"]);
        assert_eq!(
            wm.files,
            [
                "/etc/regolith/i3/config",
                "/usr/bin/tool",
                "/usr/bin/alias",
                "/var/lib/wm/state"
            ]
        );
        assert_eq!(read[1].vendor.as_deref(), Some("Fedora Project"));

        let detailed = read_files(&fs, |p| p.name != "bash").unwrap();
        let names: Vec<&str> = detailed.iter().map(|(p, _, _)| p.name.as_str()).collect();
        assert_eq!(names, ["regolith-wm-config", "old"]);
        let (_, algo, files) = &detailed[0];
        assert_eq!(*algo, DigestAlgo::Sha256);
        assert_eq!(files.len(), 6);
        assert!(files[0].mode & 0o170_000 == 0o040_000 && !files[0].is_regular());
        assert!(files[1].is_config() && files[1].is_regular());
        assert_eq!(files[1].digest, crate::sha256::hex(b"x\n"));
        assert_eq!(files[1].mode, 0o100_644);
        assert!(!files[2].is_config());
        assert!(files[3].is_link() && files[3].link == "tool" && files[3].digest.is_empty());
        assert_eq!(files[4].state, 2);
        assert_eq!(files[5].flags, FILE_GHOST);
        // Without FILEDIGESTALGO the digests are MD5, as rpm before 4.6 wrote.
        assert_eq!(detailed[1].1, DigestAlgo::Md5);
        std::fs::remove_file(tree.path(PATHS[0])).unwrap();
        assert!(read_files(&fs, |_| true).unwrap().is_empty());
    }

    #[test]
    fn dependency_triples_and_file_owners() {
        let blob = header(&[
            tagged(TAG_NAME, string("p")),
            tagged(TAG_REQUIRENAME, strings(&["a", "rpmlib(X)", "b", "c"])),
            tagged(
                TAG_REQUIREFLAGS,
                int32(&[12, 1 << 24 | 8, 1 << 10, 1 << 10 | 1 << 29]),
            ),
            tagged(TAG_REQUIREVERSION, strings(&["1:2-3", "4", "", ""])),
            tagged(TAG_CONFLICTNAME, strings(&["c", "(x and y)"])),
            tagged(TAG_CONFLICTFLAGS, int32(&[2, 0])),
            tagged(TAG_CONFLICTVERSION, strings(&["2", ""])),
            tagged(TAG_OBSOLETENAME, strings(&["o"])),
            tagged(TAG_BASENAMES, strings(&["f"])),
            tagged(TAG_DIRNAMES, strings(&["/d/"])),
            tagged(TAG_DIRINDEXES, int32(&[0])),
            tagged(TAG_FILEUSERNAME, strings(&["root"])),
            tagged(TAG_FILEGROUPNAME, strings(&["adm"])),
        ]);
        let p = parse_header(&blob).unwrap();
        let requires = &p.dependencies.requires;
        let texts: Vec<String> = requires.iter().map(Dependency::text).collect();
        assert_eq!(texts, ["a >= 1:2-3", "rpmlib(X) = 4", "b", "c"]);
        assert!(requires[1].is_rpmlib() && !requires[0].is_rpmlib());
        // `post` alone is needed only while installing; `meta` keeps it.
        assert!(requires[2].install_time_only());
        assert!(!requires[3].install_time_only());
        // The unversioned list is as before.
        assert_eq!(p.requires, ["a", "b", "c"]);
        let conflicts = &p.dependencies.conflicts;
        assert_eq!(conflicts[0].text(), "c < 2");
        assert!(conflicts[1].is_rich() && conflicts[1].text() == "(x and y)");
        // Missing flags and versions read as none.
        assert_eq!(p.dependencies.obsoletes[0].text(), "o");
        assert!(p.dependencies.provides.is_empty());
        let (_, files) = parse_files(&blob).unwrap();
        assert_eq!(
            (files[0].user.as_str(), files[0].group.as_str()),
            ("root", "adm")
        );
        assert_eq!(operator(SENSE_LESS | SENSE_GREATER), None);
    }

    #[test]
    fn versions_compare_as_rpmvercmp_does() {
        use Ordering::{Equal, Greater, Less};
        // From rpm's own rpmvercmp test table.
        let cases = [
            ("1.0", "1.0", Equal),
            ("1.0", "2.0", Less),
            ("2.0.1", "2.0", Greater),
            ("2.0.1a", "2.0.1", Greater),
            ("5.5p1", "5.5p2", Less),
            ("5.5p10", "5.5p1", Greater),
            ("10xyz", "10.1xyz", Less),
            ("xyz10", "xyz10.1", Less),
            ("xyz.4", "8", Less),
            ("8", "xyz.4", Greater),
            ("1.0aa", "1.0a", Greater),
            ("1.010", "1.10", Equal),
            ("20101121", "20101122", Less),
            ("2_0", "2.0", Equal),
            ("a+", "a_", Equal),
            ("1.0~rc1", "1.0", Less),
            ("1.0~rc1", "1.0~rc2", Less),
            ("1.0~rc1~git123", "1.0~rc1", Less),
            ("1.0^", "1.0", Greater),
            ("1.0^git1", "1.0", Greater),
            ("1.0^git1", "1.01", Less),
            ("1.0^20160101", "1.0.1", Less),
            ("1.0^git1~pre", "1.0^git1", Less),
            ("1.0~rc1^git1", "1.0~rc1", Greater),
            ("1.0", "1.0^", Less),
        ];
        for (a, b, order) in cases {
            assert_eq!(vercmp(a, b), order, "{a} against {b}");
            assert_eq!(vercmp(b, a), order.reverse(), "{b} against {a}");
        }
    }

    #[test]
    fn evr_texts_compare_by_epoch_version_then_release() {
        use Ordering::{Equal, Greater, Less};
        assert_eq!(evrcmp("1:1.0-1.fc44", "2.0-1.fc44"), Greater);
        assert_eq!(evrcmp("0:1.0-1.fc44", "1.0-1.fc44"), Equal);
        assert_eq!(evrcmp("1.0-1.fc44", "1.0-2.fc44"), Less);
        assert_eq!(
            evrcmp(
                "0.11.0-1.20261205.085754gitca9ee64.fc44",
                "0.11.0-1.20261120.203457gitf2d0076.fc44"
            ),
            Greater
        );
        assert_eq!(evrcmp("6.0.1-1.fc44", "6.0.1-1.fc44"), Equal);
        // An epoch that is not a number is part of the version.
        assert_eq!(evrcmp("x:1.0-1", "1.0-1"), Less);
    }

    #[test]
    fn entries_of_the_wrong_type_read_as_empty() {
        // A name stored as an integer, a version as a string array of
        // nothing, an epoch stored as a string: rpm never writes these,
        // a damaged header may hold them.
        let blob = header(&[
            tagged(TAG_NAME, string("n")),
            tagged(TAG_VERSION, int32(&[1])),
            tagged(TAG_EPOCH, string("3")),
            tagged(TAG_ARCH, chars(b"x")),
            tagged(TAG_INSTALLTIME, int16(&[7])),
        ]);
        let p = parse_header(&blob).unwrap();
        assert_eq!(p.version, "");
        assert_eq!(p.epoch, None);
        assert_eq!(p.arch, None);
        assert_eq!(p.install_time, Some(7));
        // A header whose name is not a string has no name.
        assert_eq!(
            parse_header(&header(&[tagged(TAG_NAME, int32(&[1]))])),
            None
        );
        // An entry whose offset is past the data store reads as absent.
        let mut bad = header(&[
            tagged(TAG_NAME, string("n")),
            tagged(TAG_VERSION, string("1")),
        ]);
        bad[8 + 16 + 8..8 + 16 + 12].copy_from_slice(&1000u32.to_be_bytes());
        assert_eq!(parse_header(&bad).unwrap().version, "");
        // An index longer than the blob is not a header.
        let mut long = header(&[tagged(TAG_NAME, string("n"))]);
        long[..4].copy_from_slice(&u32::MAX.to_be_bytes());
        assert_eq!(parse_header(&long), None);
        assert_eq!(parse_files(&long), None);
    }

    #[test]
    fn a_database_path_that_is_not_a_file() {
        let tree = TempTree::new();
        let fs = RootFs::new(tree.root()).unwrap();
        tree.dir(PATHS[0]);
        assert_eq!(locate(&fs).unwrap(), Some(PATHS[0]));
        assert_eq!(read(&fs).unwrap(), None);
        assert!(read_files(&fs, |_| true).unwrap().is_empty());
        // The older location, a link to the first on current systems.
        let tree = TempTree::new();
        let fs = RootFs::new(tree.root()).unwrap();
        tree.file(PATHS[1], database(&[package("old-place", None, &[])]));
        assert_eq!(locate(&fs).unwrap(), Some(PATHS[1]));
        assert_eq!(read(&fs).unwrap().unwrap()[0].name, "old-place");
    }

    #[test]
    fn databases_written_by_rpm_on_fedora_44_and_45() {
        let fixtures =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/rpmdb");
        for (release, rpm) in [("44", "6.0.2"), ("45", "6.1.0")] {
            let tree = TempTree::new();
            let fs = RootFs::new(tree.root()).unwrap();
            let bytes =
                std::fs::read(fixtures.join(format!("fedora-{release}/rpmdb.sqlite"))).unwrap();
            tree.file(PATHS[0], &bytes);
            let packages = read(&fs).unwrap().unwrap();
            let names: Vec<&str> = packages.iter().map(|p| p.name.as_str()).collect();
            assert_eq!(
                names,
                ["fixture-base", "regolith-fixture", "fixture-weak"],
                "rpm {rpm}"
            );
            let dist = format!("3.fc{release}");
            let base = &packages[0];
            assert_eq!(base.evr(), format!("2:1.2-{dist}"));
            assert_eq!(base.arch.as_deref(), Some("noarch"));
            assert_eq!(base.vendor.as_deref(), Some("Fedora Project"));
            assert_eq!(base.files, ["/usr/bin/fixture-base"]);
            let wm = &packages[1];
            assert_eq!(wm.evr(), format!("1.2-{dist}"));
            assert_eq!(wm.vendor.as_deref(), Some("Fedora Copr - group @regolith"));
            assert!(wm.install_time.is_some_and(|t| t > 1_700_000_000));
            // rpm adds the requirement on the package's own config() provide.
            assert_eq!(
                wm.requires,
                ["/usr/bin/sh", "config(regolith-fixture)", "fixture-base"]
            );
            assert_eq!(wm.recommends, ["fixture-weak"]);
            assert!(
                wm.provides
                    .contains(&("regolith-desktop-session".to_owned(), None))
            );
            assert!(
                wm.provides
                    .contains(&("regolith-fixture".to_owned(), Some(format!("1.2-{dist}"))))
            );
            // The %doc file --excludedocs left out is not on disk; the
            // directory is not a file; the %ghost file is.
            assert_eq!(
                wm.files,
                [
                    "/etc/regolith/fixture/config",
                    "/usr/bin/fixture-alias",
                    "/usr/bin/fixture-tool",
                    "/var/lib/fixture/state"
                ]
            );
            assert_eq!(
                packages[2].supplements,
                ["(regolith-fixture and fixture-base)"]
            );

            let detailed = read_files(&fs, |p| p.name == "regolith-fixture").unwrap();
            let (_, algo, files) = &detailed[0];
            assert_eq!(*algo, DigestAlgo::Sha256);
            let by_path = |path: &str| files.iter().find(|f| f.path == path).unwrap();
            let config = by_path("/etc/regolith/fixture/config");
            assert!(config.is_config() && config.is_regular());
            assert_eq!(config.digest, crate::sha256::hex(b"x\n"));
            let alias = by_path("/usr/bin/fixture-alias");
            assert!(alias.is_link() && alias.link == "fixture-tool");
            assert_eq!(by_path("/usr/bin/fixture-tool").mode, 0o100_755);
            assert_eq!(by_path("/usr/share/doc/regolith-fixture/README").state, 2);
            assert_eq!(
                by_path("/var/lib/fixture/state").flags & FILE_GHOST,
                FILE_GHOST
            );
            assert_eq!(by_path("/etc/regolith/fixture").mode & 0o170_000, 0o040_000);
        }
    }
}
