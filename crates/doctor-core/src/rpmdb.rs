//! rpm's database under the root: the installed packages of Fedora and
//! its relatives, read from `rpmdb.sqlite` without running rpm.
//!
//! Each row of the database's `Packages` table holds one installed
//! package's header: an index of tagged entries followed by their data,
//! as `headerExport` writes it (no lead, no magic). The doctor reads the
//! name, epoch, version, release, architecture, what the package provides
//! and the files it installed.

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
const TAG_FILEMODES: u32 = 1030;
const TAG_FILESTATES: u32 = 1029;
const TAG_ARCH: u32 = 1022;
const TAG_PROVIDENAME: u32 = 1047;
const TAG_PROVIDEFLAGS: u32 = 1112;
const TAG_PROVIDEVERSION: u32 = 1113;
const TAG_DIRINDEXES: u32 = 1116;
const TAG_BASENAMES: u32 = 1117;
const TAG_DIRNAMES: u32 = 1118;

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
    /// What it provides: names, with the version of an `=` provide.
    pub provides: Vec<(String, Option<String>)>,
    /// The paths of the files it put on disk, directories left out.
    pub files: Vec<String>,
}

impl RpmPackage {
    /// `[epoch:]version-release`.
    pub fn evr(&self) -> String {
        match self.epoch {
            Some(epoch) => format!("{epoch}:{}-{}", self.version, self.release),
            None => format!("{}-{}", self.version, self.release),
        }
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

/// The package a header blob describes; `None` when the blob is not a
/// header or has no name.
pub fn parse_header(blob: &[u8]) -> Option<RpmPackage> {
    let word = |at: usize| -> Option<u32> {
        Some(u32::from_be_bytes(blob.get(at..at + 4)?.try_into().ok()?))
    };
    let index_len = word(0)? as usize;
    let data_len = word(4)? as usize;
    let store = 8usize.checked_add(index_len.checked_mul(16)?)?;
    let data = blob.get(store..store.checked_add(data_len)?)?;
    let entry = |tag: u32| -> Option<Entry<'_>> {
        (0..index_len).find_map(|i| {
            let at = 8 + 16 * i;
            if word(at)? != tag {
                return None;
            }
            let offset = word(at + 8)? as usize;
            Some(Entry {
                kind: word(at + 4)?,
                count: word(at + 12)? as usize,
                data: data.get(offset..)?,
            })
        })
    };
    let strings = |tag| entry(tag).map(|e| e.strings()).unwrap_or_default();
    let integers = |tag| entry(tag).map(|e| e.integers()).unwrap_or_default();

    let name = entry(TAG_NAME)?.string()?;
    let provide_versions = strings(TAG_PROVIDEVERSION);
    let provide_flags = integers(TAG_PROVIDEFLAGS);
    let provides = strings(TAG_PROVIDENAME)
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

    let dirs = strings(TAG_DIRNAMES);
    let dir_index = integers(TAG_DIRINDEXES);
    let modes = integers(TAG_FILEMODES);
    let states = integers(TAG_FILESTATES);
    let files = strings(TAG_BASENAMES)
        .into_iter()
        .enumerate()
        .filter(|(i, _)| {
            let directory = modes.get(*i).is_some_and(|m| m & 0o170000 == 0o040000);
            let absent = states
                .get(*i)
                .is_some_and(|s| STATES_NOT_ON_DISK.contains(s));
            !directory && !absent
        })
        .filter_map(|(i, base)| {
            let dir = dirs.get(usize::try_from(*dir_index.get(i)?).ok()?)?;
            Some(format!("{dir}{base}"))
        })
        .collect();

    Some(RpmPackage {
        name,
        epoch: integers(TAG_EPOCH)
            .first()
            .and_then(|&e| u32::try_from(e).ok()),
        version: entry(TAG_VERSION)
            .and_then(|e| e.string())
            .unwrap_or_default(),
        release: entry(TAG_RELEASE)
            .and_then(|e| e.string())
            .unwrap_or_default(),
        arch: entry(TAG_ARCH).and_then(|e| e.string()),
        provides,
        files,
    })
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

/// The installed packages; `None` when the root has no rpm database. A
/// database that is not valid is an error.
pub fn read(fs: &RootFs) -> Result<Option<Vec<RpmPackage>>, FsError> {
    let Some(path) = locate(fs)? else {
        return Ok(None);
    };
    let Some(main) = fs.read(path)? else {
        return Ok(None);
    };
    let wal = fs.read(format!("{path}-wal"))?;
    let invalid = |e: sqlite::Error| FsError::Io {
        path: path.into(),
        source: io::Error::new(io::ErrorKind::InvalidData, e.to_string()),
    };
    let db = Database::open(main, wal).map_err(invalid)?;
    packages(&db).map(Some).map_err(invalid)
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
}
