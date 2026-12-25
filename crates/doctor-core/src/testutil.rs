//! Throw-away directory trees for tests, here and (with the `testing`
//! feature) in the crates that depend on this one.

use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

/// JSON values for recorded probe answers, so that the crates that depend
/// on this one need no JSON dependency of their own to build them.
pub use serde_json::{Value, json};

/// A temporary directory removed on drop.
#[derive(Debug)]
pub struct TempTree {
    dir: PathBuf,
}

impl TempTree {
    /// A new, empty directory.
    ///
    /// # Panics
    ///
    /// When the directory cannot be created.
    pub fn new() -> Self {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "regolith-doctor-test-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        // A leftover from an earlier process with the same id.
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir(&dir).unwrap();
        TempTree { dir }
    }

    /// The directory on the host.
    pub fn root(&self) -> &Path {
        &self.dir
    }

    /// Host path of a path in the tree. A leading `/` is allowed, so paths
    /// can be written as they appear on the inspected system.
    pub fn path(&self, rel: &str) -> PathBuf {
        self.dir.join(rel.trim_start_matches('/'))
    }

    fn parent(&self, rel: &str) -> PathBuf {
        let path = self.path(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        path
    }

    /// Writes a file, creating parent directories.
    pub fn file(&self, rel: &str, contents: impl AsRef<[u8]>) -> &Self {
        std::fs::write(self.parent(rel), contents).unwrap();
        self
    }

    /// Creates a directory and its parents.
    pub fn dir(&self, rel: &str) -> &Self {
        std::fs::create_dir_all(self.path(rel)).unwrap();
        self
    }

    /// Creates a symbolic link to `target`.
    pub fn link(&self, rel: &str, target: impl AsRef<Path>) -> &Self {
        symlink(target, self.parent(rel)).unwrap();
        self
    }

    /// Creates a Unix socket, a file that is neither regular nor a directory.
    pub fn socket(&self, rel: &str) -> &Self {
        std::os::unix::net::UnixListener::bind(self.parent(rel)).unwrap();
        self
    }

    /// Writes an executable shell script running `body` and returns its
    /// host path, once the script can be started.
    ///
    /// A process another test forks while the script is open for writing
    /// holds it open until that process starts its own program, and
    /// starting the script meanwhile fails with "Text file busy". So the
    /// script is started, and killed straight away, until it starts.
    ///
    /// # Panics
    ///
    /// When the script cannot be written, or does not start within five
    /// seconds.
    pub fn script(&self, rel: &str, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        use std::process::{Command, Stdio};
        let path = self.path(rel);
        self.file(rel, format!("#!/bin/sh\n{body}\n"));
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        let started = (0..500).any(|_| {
            let child = Command::new(&path)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn();
            let wait = if child.is_ok() { 0 } else { 10 };
            std::thread::sleep(std::time::Duration::from_millis(wait));
            child
                .map(|mut child| {
                    let _ = child.kill();
                    let _ = child.wait();
                })
                .is_ok()
        });
        assert!(started, "{} does not start", path.display());
        path
    }
}

impl Default for TempTree {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for TempTree {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// The serialised form of a GVariant value (normal form, little-endian).
pub fn serialize(value: &crate::gvariant::Value) -> Vec<u8> {
    use crate::gvariant::Value;
    match value {
        Value::Bool(b) => vec![u8::from(*b)],
        Value::Byte(b) => vec![*b],
        Value::Int16(v) => v.to_le_bytes().to_vec(),
        Value::Uint16(v) => v.to_le_bytes().to_vec(),
        Value::Int32(v) | Value::Handle(v) => v.to_le_bytes().to_vec(),
        Value::Uint32(v) => v.to_le_bytes().to_vec(),
        Value::Int64(v) => v.to_le_bytes().to_vec(),
        Value::Uint64(v) => v.to_le_bytes().to_vec(),
        Value::Double(v) => v.to_le_bytes().to_vec(),
        Value::String(s) | Value::ObjectPath(s) | Value::Signature(s) => {
            let mut out = s.as_bytes().to_vec();
            out.push(0);
            out
        }
        Value::Variant(inner) => variant(inner),
        Value::Maybe(ty, inner) => match inner {
            None => Vec::new(),
            Some(inner) => {
                let mut out = serialize(inner);
                if ty.element().fixed_size().is_none() {
                    out.push(0);
                }
                out
            }
        },
        Value::Array(ty, items) => {
            let element = ty.element();
            let mut body = Vec::new();
            let mut ends = Vec::new();
            for item in items {
                align(&mut body, element.alignment());
                body.extend(serialize(item));
                ends.push(body.len());
            }
            if element.fixed_size().is_some() {
                body
            } else {
                offsets(body, &ends)
            }
        }
        Value::Tuple(items) => members(value, items.iter().collect()),
        Value::DictEntry(k, v) => members(value, vec![k, v]),
    }
}

/// The serialised form of a tuple or dictionary entry `value` whose
/// members are `items`: each aligned, with the end offsets of the
/// variable-size ones but the last, last first.
fn members(value: &crate::gvariant::Value, items: Vec<&crate::gvariant::Value>) -> Vec<u8> {
    let ty = value.ty();
    if items.is_empty() {
        return vec![0];
    }
    let mut body = Vec::new();
    let mut ends = Vec::new();
    for (i, item) in items.iter().enumerate() {
        let item_ty = item.ty();
        align(&mut body, item_ty.alignment());
        body.extend(serialize(item));
        if item_ty.fixed_size().is_none() && i + 1 < items.len() {
            ends.push(body.len());
        }
    }
    if ty.fixed_size().is_some() {
        align(&mut body, ty.alignment());
        return body;
    }
    ends.reverse();
    offsets(body, &ends)
}

/// Pads `out` to a multiple of `alignment`.
fn align(out: &mut Vec<u8>, alignment: usize) {
    while out.len() % alignment != 0 {
        out.push(0);
    }
}

/// `body` followed by the offsets `ends`, each as wide as the whole needs.
fn offsets(body: Vec<u8>, ends: &[usize]) -> Vec<u8> {
    let mut size = 1;
    while size < 8 && body.len() + ends.len() * size > (1usize << (8 * size)) - 1 {
        size *= 2;
    }
    let mut out = body;
    for end in ends {
        out.extend_from_slice(&end.to_le_bytes()[..size]);
    }
    out
}

/// The serialised form of a value inside a variant, as dconf stores it.
pub fn variant(value: &crate::gvariant::Value) -> Vec<u8> {
    let mut out = serialize(value);
    out.push(0);
    out.extend_from_slice(value.type_string().as_bytes());
    out
}

/// A GVDB file, as dconf databases are: one table holding `values` (key
/// path, serialised variant) and, when `locks` is not empty, a `.locks`
/// table with those key paths. Every name is a root item and there is one
/// hash bucket, which dconf's reader accepts.
pub fn gvdb(values: &[(&str, Vec<u8>)], locks: &[&str]) -> Vec<u8> {
    fn hash(key: &str) -> u32 {
        key.bytes().fold(5381u32, |h, b| {
            h.wrapping_mul(33).wrapping_add(b as i8 as u32)
        })
    }
    fn pad(out: &mut Vec<u8>, alignment: usize) {
        while out.len() % alignment != 0 {
            out.push(0);
        }
    }
    fn table(out: &mut Vec<u8>, values: &[(&str, Vec<u8>)], locks: &[&str]) -> (u32, u32) {
        let mut items: Vec<(String, u8, u32, u32, u32, u16)> = Vec::new();
        for (key, bytes) in values {
            let key_start = out.len() as u32;
            out.extend_from_slice(key.as_bytes());
            pad(out, 8);
            let start = out.len() as u32;
            out.extend_from_slice(bytes);
            items.push((
                (*key).into(),
                b'v',
                start,
                out.len() as u32,
                key_start,
                key.len() as u16,
            ));
        }
        if !locks.is_empty() {
            let empty = variant(&crate::gvariant::Value::String(String::new()));
            let lock_values: Vec<(&str, Vec<u8>)> =
                locks.iter().map(|k| (*k, empty.clone())).collect();
            let key_start = out.len() as u32;
            out.extend_from_slice(b".locks");
            pad(out, 4);
            let (start, end) = table(out, &lock_values, &[]);
            items.push((".locks".into(), b'H', start, end, key_start, 6));
        }
        pad(out, 4);
        let start = out.len() as u32;
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&1u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        for (key, kind, vstart, vend, key_start, key_size) in &items {
            out.extend_from_slice(&hash(key).to_le_bytes());
            out.extend_from_slice(&u32::MAX.to_le_bytes());
            out.extend_from_slice(&key_start.to_le_bytes());
            out.extend_from_slice(&key_size.to_le_bytes());
            out.push(*kind);
            out.push(0);
            out.extend_from_slice(&vstart.to_le_bytes());
            out.extend_from_slice(&vend.to_le_bytes());
        }
        (start, out.len() as u32)
    }
    let mut out = vec![0u8; 24];
    out[0..8].copy_from_slice(b"GVariant");
    let (start, end) = table(&mut out, values, locks);
    out[16..20].copy_from_slice(&start.to_le_bytes());
    out[20..24].copy_from_slice(&end.to_le_bytes());
    out
}

/// The type, count and data of one rpm header entry.
type RpmData = (u32, usize, Vec<u8>);

/// One file of an [`Rpm`] test package, as rpm records it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RpmFile {
    /// The path.
    pub path: String,
    /// `st_mode`: the file type and the permission bits.
    pub mode: u16,
    /// `RPMFILE_*` flags.
    pub flags: u32,
    /// The hex digest of a regular file's contents.
    pub digest: String,
    /// A link's target.
    pub link: String,
    /// `RPMFILE_STATE_*`.
    pub state: u8,
}

impl RpmFile {
    /// A regular file with these contents (SHA-256 digest).
    pub fn regular(path: &str, contents: &str) -> RpmFile {
        RpmFile {
            path: path.to_owned(),
            mode: 0o100_644,
            flags: 0,
            digest: crate::sha256::hex(contents.as_bytes()),
            link: String::new(),
            state: 0,
        }
    }

    /// A `%config(noreplace)` file with these contents.
    pub fn config(path: &str, contents: &str) -> RpmFile {
        RpmFile {
            flags: 1 | 16,
            ..RpmFile::regular(path, contents)
        }
    }

    /// A symbolic link.
    pub fn link(path: &str, target: &str) -> RpmFile {
        RpmFile {
            path: path.to_owned(),
            mode: 0o120_777,
            flags: 0,
            digest: String::new(),
            link: target.to_owned(),
            state: 0,
        }
    }

    /// A directory.
    pub fn dir(path: &str) -> RpmFile {
        RpmFile {
            path: path.to_owned(),
            mode: 0o040_755,
            flags: 0,
            digest: String::new(),
            link: String::new(),
            state: 0,
        }
    }

    /// The same file with these `RPMFILE_*` flags.
    pub fn with_flags(mut self, flags: u32) -> RpmFile {
        self.flags = flags;
        self
    }

    /// The same file in this `RPMFILE_STATE_*`.
    pub fn with_state(mut self, state: u8) -> RpmFile {
        self.state = state;
        self
    }
}

/// A package of an rpm database built by [`rpm_database`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Rpm {
    /// `Name`.
    pub name: String,
    /// `Epoch`.
    pub epoch: Option<i32>,
    /// `Version`.
    pub version: String,
    /// `Release`.
    pub release: String,
    /// `Arch`.
    pub arch: Option<String>,
    /// `Vendor`.
    pub vendor: Option<String>,
    /// `SourceRPM`; absent when `None`.
    pub source_rpm: Option<String>,
    /// `InstallTime`.
    pub install_time: Option<i32>,
    /// What it provides besides itself.
    pub provides: Vec<String>,
    /// What it requires.
    pub requires: Vec<String>,
    /// What it recommends.
    pub recommends: Vec<String>,
    /// What it supplements.
    pub supplements: Vec<String>,
    /// Its files.
    pub files: Vec<RpmFile>,
    /// `FILEDIGESTALGO`; absent when `None`.
    pub digest_algo: Option<i32>,
}

impl Rpm {
    /// A Fedora package: version 1.0, release 1.fc44, x86_64, SHA-256 file
    /// digests.
    pub fn new(name: &str) -> Rpm {
        Rpm {
            name: name.to_owned(),
            version: "1.0".to_owned(),
            release: "1.fc44".to_owned(),
            arch: Some("x86_64".to_owned()),
            vendor: Some("Fedora Project".to_owned()),
            digest_algo: Some(8),
            ..Rpm::default()
        }
    }

    /// A package of the Regolith COPR.
    pub fn regolith(name: &str) -> Rpm {
        Rpm {
            vendor: Some("Fedora Copr - group @regolith".to_owned()),
            ..Rpm::new(name)
        }
    }

    /// The same package with these files.
    pub fn with_files(mut self, files: Vec<RpmFile>) -> Rpm {
        self.files = files;
        self
    }

    /// The header blob rpm would store.
    pub fn header(&self) -> Vec<u8> {
        fn string(s: &str) -> (u32, usize, Vec<u8>) {
            let mut b = s.as_bytes().to_vec();
            b.push(0);
            (6, 1, b)
        }
        fn strings<S: AsRef<str>>(list: &[S]) -> (u32, usize, Vec<u8>) {
            let mut b = Vec::new();
            for s in list {
                b.extend(s.as_ref().as_bytes());
                b.push(0);
            }
            (8, list.len(), b)
        }
        fn int32(list: &[i32]) -> (u32, usize, Vec<u8>) {
            (
                4,
                list.len(),
                list.iter().flat_map(|n| n.to_be_bytes()).collect(),
            )
        }
        let evr = format!("{}-{}", self.version, self.release);
        let mut provide_names = vec![self.name.clone()];
        provide_names.extend(self.provides.iter().cloned());
        let mut provide_flags = vec![8];
        provide_flags.extend(self.provides.iter().map(|_| 0));
        let mut provide_versions = vec![evr];
        provide_versions.extend(self.provides.iter().map(|_| String::new()));
        let mut entries: Vec<(u32, RpmData)> = vec![
            (1000, string(&self.name)),
            (1001, string(&self.version)),
            (1002, string(&self.release)),
            (1047, strings(&provide_names)),
            (1112, int32(&provide_flags)),
            (1113, strings(&provide_versions)),
        ];
        if let Some(arch) = &self.arch {
            entries.push((1022, string(arch)));
        }
        if let Some(epoch) = self.epoch {
            entries.push((1003, int32(&[epoch])));
        }
        if let Some(vendor) = &self.vendor {
            entries.push((1011, string(vendor)));
        }
        if let Some(source) = &self.source_rpm {
            entries.push((1044, string(source)));
        }
        if let Some(time) = self.install_time {
            entries.push((1008, int32(&[time])));
        }
        let mut requires = self.requires.clone();
        requires.push("rpmlib(CompressedFileNames)".to_owned());
        entries.push((1049, strings(&requires)));
        if !self.recommends.is_empty() {
            entries.push((5046, strings(&self.recommends)));
        }
        if !self.supplements.is_empty() {
            entries.push((5052, strings(&self.supplements)));
        }
        if let Some(algo) = self.digest_algo {
            entries.push((5011, int32(&[algo])));
        }
        if !self.files.is_empty() {
            let mut dirs: Vec<String> = Vec::new();
            let mut index = Vec::new();
            let mut bases = Vec::new();
            for f in &self.files {
                let (dir, base) = f.path.rsplit_once('/').expect("an absolute path");
                let dir = format!("{dir}/");
                let i = dirs.iter().position(|d| *d == dir).unwrap_or_else(|| {
                    dirs.push(dir.clone());
                    dirs.len() - 1
                });
                index.push(i as i32);
                bases.push(base.to_owned());
            }
            let modes: Vec<u8> = self
                .files
                .iter()
                .flat_map(|f| f.mode.to_be_bytes())
                .collect();
            let flags: Vec<i32> = self.files.iter().map(|f| f.flags as i32).collect();
            let digests: Vec<&str> = self.files.iter().map(|f| f.digest.as_str()).collect();
            let links: Vec<&str> = self.files.iter().map(|f| f.link.as_str()).collect();
            let states: Vec<u8> = self.files.iter().map(|f| f.state).collect();
            entries.push((1117, strings(&bases)));
            entries.push((1118, strings(&dirs)));
            entries.push((1116, int32(&index)));
            entries.push((1030, (3, self.files.len(), modes)));
            entries.push((1037, int32(&flags)));
            entries.push((1035, strings(&digests)));
            entries.push((1036, strings(&links)));
            entries.push((1029, (1, states.len(), states)));
        }
        rpm_header(
            &entries
                .into_iter()
                .map(|(tag, (kind, count, data))| (tag, kind, count, data))
                .collect::<Vec<_>>(),
        )
    }
}

/// A header blob with the given entries (tag, type, count, data), each
/// aligned as rpm aligns its type.
pub fn rpm_header(entries: &[(u32, u32, usize, Vec<u8>)]) -> Vec<u8> {
    let mut index = Vec::new();
    let mut data = Vec::new();
    for (tag, kind, count, bytes) in entries {
        let align = match kind {
            3 => 2,
            4 => 4,
            5 => 8,
            _ => 1,
        };
        while data.len() % align != 0 {
            data.push(0);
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

/// A SQLite database holding one named table, with consecutive row IDs.
///
/// # Panics
/// When there are no rows or a row is too large for a 4096-byte page.
pub fn sqlite_table(name: &str, rows: Vec<Vec<crate::sqlite::Value>>) -> Vec<u8> {
    let mut builder = crate::sqlite::tests::Builder::new(4096);
    let rows: Vec<_> = rows
        .into_iter()
        .enumerate()
        .map(|(index, row)| (index as i64 + 1, row))
        .collect();
    let root = builder.table(&rows, 1);
    builder.finish(&[(name, root)])
}

/// An `rpmdb.sqlite` holding the packages, in order.
pub fn rpm_database(packages: &[Rpm]) -> Vec<u8> {
    rpm_database_of_headers(&packages.iter().map(Rpm::header).collect::<Vec<_>>())
}

/// An `rpmdb.sqlite` holding the header blobs, in order.
pub fn rpm_database_of_headers(headers: &[Vec<u8>]) -> Vec<u8> {
    use crate::sqlite::Value;
    let mut b = crate::sqlite::tests::Builder::new(4096);
    let rows: Vec<(i64, Vec<Value>)> = headers
        .iter()
        .enumerate()
        .map(|(i, h)| (i as i64 + 1, vec![Value::Null, Value::Blob(h.clone())]))
        .collect();
    // One row per leaf: a header with files fills most of a page.
    let root = b.table(&rows, 1);
    b.finish(&[("Packages", root)])
}

/// A journal file holding `entries` (`__REALTIME_TIMESTAMP` and fields),
/// in the regular or the compact layout, laid out as journald lays it out:
/// header, the two hash tables, field objects, data objects (each with its
/// first entry and an entry array for the others), entry objects. The
/// payloads listed in `compressed` are flagged as ZSTD-compressed (and
/// left as they are). Hash values are not computed: the doctor walks the
/// chains rather than hashing.
pub fn journal_file(
    entries: &[(u64, Vec<(&str, String)>)],
    compact: bool,
    compressed: &[&str],
) -> Vec<u8> {
    const HEADER: u64 = 272;
    const BUCKETS: u64 = 7;
    fn align(n: u64) -> u64 {
        n.div_ceil(8) * 8
    }
    // Distinct field names and payloads, in first-seen order.
    let mut names: Vec<String> = Vec::new();
    let mut payloads: Vec<(String, usize, Vec<usize>)> = Vec::new();
    for (i, (_, fields)) in entries.iter().enumerate() {
        for (name, value) in fields {
            let payload = format!("{name}={value}");
            let field = match names.iter().position(|n| n == name) {
                Some(f) => f,
                None => {
                    names.push((*name).to_owned());
                    names.len() - 1
                }
            };
            match payloads.iter_mut().find(|(p, _, _)| *p == payload) {
                Some((_, _, list)) => list.push(i),
                None => payloads.push((payload, field, vec![i])),
            }
        }
    }
    let data_fixed: u64 = if compact { 72 } else { 64 };
    let item: u64 = if compact { 4 } else { 16 };
    let array_item: u64 = if compact { 4 } else { 8 };
    let table_size = 16 + BUCKETS * 16;
    let field_table = HEADER;
    let data_table = field_table + table_size;
    let mut at = data_table + table_size;
    let field_at: Vec<u64> = names
        .iter()
        .map(|n| {
            let here = at;
            at += align(40 + n.len() as u64);
            here
        })
        .collect();
    let data_at: Vec<u64> = payloads
        .iter()
        .map(|(p, _, _)| {
            let here = at;
            at += align(data_fixed + p.len() as u64);
            here
        })
        .collect();
    let array_at: Vec<u64> = payloads
        .iter()
        .map(|(_, _, list)| {
            if list.len() < 2 {
                return 0;
            }
            let here = at;
            at += align(24 + array_item * (list.len() as u64 - 1));
            here
        })
        .collect();
    let entry_at: Vec<u64> = entries
        .iter()
        .map(|(_, fields)| {
            let here = at;
            at += align(64 + item * fields.len() as u64);
            here
        })
        .collect();
    let mut out = vec![0u8; at as usize];
    let put64 = |out: &mut Vec<u8>, at: u64, v: u64| {
        out[at as usize..at as usize + 8].copy_from_slice(&v.to_le_bytes());
    };
    let put32 = |out: &mut Vec<u8>, at: u64, v: u32| {
        out[at as usize..at as usize + 4].copy_from_slice(&v.to_le_bytes());
    };
    let object = |out: &mut Vec<u8>, at: u64, kind: u8, flags: u8, size: u64| {
        out[at as usize] = kind;
        out[at as usize + 1] = flags;
        out[at as usize + 8..at as usize + 16].copy_from_slice(&size.to_le_bytes());
    };
    // Header.
    out[..8].copy_from_slice(b"LPKSHHRH");
    put32(&mut out, 12, 4 | if compact { 16 } else { 0 });
    put64(&mut out, 88, HEADER);
    put64(&mut out, 96, at - HEADER);
    put64(&mut out, 104, data_table + 16);
    put64(&mut out, 112, BUCKETS * 16);
    put64(&mut out, 120, field_table + 16);
    put64(&mut out, 128, BUCKETS * 16);
    put64(&mut out, 152, entries.len() as u64);
    // Hash tables; fields chain through their buckets, name length modulo
    // the bucket count.
    object(&mut out, field_table, 5, 0, table_size);
    object(&mut out, data_table, 4, 0, table_size);
    let mut tails: Vec<u64> = vec![0; BUCKETS as usize];
    for (f, name) in names.iter().enumerate() {
        let bucket = name.len() as u64 % BUCKETS;
        let slot = field_table + 16 + bucket * 16;
        if tails[bucket as usize] == 0 {
            put64(&mut out, slot, field_at[f]);
        } else {
            put64(&mut out, tails[bucket as usize] + 24, field_at[f]);
        }
        put64(&mut out, slot + 8, field_at[f]);
        tails[bucket as usize] = field_at[f];
        object(&mut out, field_at[f], 2, 0, 40 + name.len() as u64);
        let start = field_at[f] as usize + 40;
        out[start..start + name.len()].copy_from_slice(name.as_bytes());
    }
    // Data objects, chained per field in first-seen order.
    let mut last_of_field: Vec<u64> = vec![0; names.len()];
    for (d, (payload, field, list)) in payloads.iter().enumerate() {
        let here = data_at[d];
        let flags = if compressed.contains(&payload.as_str()) {
            4
        } else {
            0
        };
        object(&mut out, here, 1, flags, data_fixed + payload.len() as u64);
        if last_of_field[*field] == 0 {
            put64(&mut out, field_at[*field] + 32, here);
        } else {
            put64(&mut out, last_of_field[*field] + 32, here);
        }
        last_of_field[*field] = here;
        put64(&mut out, here + 40, entry_at[list[0]]);
        put64(&mut out, here + 48, array_at[d]);
        put64(&mut out, here + 56, list.len() as u64);
        let start = (here + data_fixed) as usize;
        out[start..start + payload.len()].copy_from_slice(payload.as_bytes());
        if array_at[d] != 0 {
            let a = array_at[d];
            object(&mut out, a, 6, 0, 24 + array_item * (list.len() as u64 - 1));
            for (k, e) in list[1..].iter().enumerate() {
                let slot = a + 24 + array_item * k as u64;
                if compact {
                    put32(&mut out, slot, entry_at[*e] as u32);
                } else {
                    put64(&mut out, slot, entry_at[*e]);
                }
            }
        }
    }
    // Entries.
    for (e, (realtime, fields)) in entries.iter().enumerate() {
        let here = entry_at[e];
        object(&mut out, here, 3, 0, 64 + item * fields.len() as u64);
        put64(&mut out, here + 16, e as u64 + 1);
        put64(&mut out, here + 24, *realtime);
        for (k, (name, value)) in fields.iter().enumerate() {
            let payload = format!("{name}={value}");
            let d = payloads
                .iter()
                .position(|(p, _, _)| *p == payload)
                .expect("collected above");
            let slot = here + 64 + item * k as u64;
            if compact {
                put32(&mut out, slot, data_at[d] as u32);
            } else {
                put64(&mut out, slot, data_at[d]);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gvariant::parse_untyped;

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    #[test]
    fn values_serialise_as_glib_writes_them() {
        // Each text and what GLib 2.88's g_variant_get_data gives for it.
        for (text, glib) in [
            (
                "(byte 1, int16 -2, uint16 3, int64 -4, uint64 5)",
                "0100feff03000000fcffffffffffffff0500000000000000",
            ),
            ("@ms just \"a\"", "610000"),
            ("@mi just 7", "07000000"),
            ("@ms nothing", ""),
            ("<int32 5>", "050000000069"),
            (
                "(@as [\"a\", \"bc\"], int32 1)",
                "61006263000205000100000007",
            ),
            ("{\"k\", <uint32 9>}", "6b0000000000000009000000007502"),
            ("(int32 1, byte 2)", "0100000002000000"),
            ("@a(sv) [(\"x\", <true>)]", "7800000000000000010062020c"),
            ("()", "00"),
            ("(byte 1, \"s\", byte 2)", "0173000203"),
            ("@ai [1, 2]", "0100000002000000"),
            ("(1.5, byte 7)", "000000000000f83f0700000000000000"),
        ] {
            let value = parse_untyped(text).unwrap();
            assert_eq!(hex(&serialize(&value)), glib, "{text}");
        }
    }

    #[test]
    fn offsets_grow_past_one_byte() {
        // 30 strings of ten bytes: the 300-byte body needs two-byte ends.
        let text = format!("[{}]", vec!["\"abcdefghi\""; 30].join(", "));
        let bytes = serialize(&parse_untyped(&text).unwrap());
        assert_eq!(bytes.len(), 360);
        let ends: Vec<u16> = bytes[300..]
            .chunks(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        assert_eq!(ends, (1..=30).map(|i| i * 10).collect::<Vec<u16>>());
    }

    #[test]
    fn a_tree_is_a_default_temporary_directory_removed_on_drop() {
        let tree = TempTree::default();
        let dir = tree.root().to_owned();
        tree.file("/a/b", "x");
        assert_eq!(std::fs::read(tree.path("a/b")).unwrap(), b"x");
        drop(tree);
        assert!(!dir.exists());
    }
}
