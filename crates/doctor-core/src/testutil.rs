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
    fn align(out: &mut Vec<u8>, base: usize, alignment: usize) {
        while (out.len() - base) % alignment != 0 {
            out.push(0);
        }
    }
    fn offsets(body: Vec<u8>, ends: &[usize]) -> Vec<u8> {
        let mut size = 1;
        while size < 8 && body.len() + ends.len() * size > (1usize << (8 * size)) - 1 {
            size *= 2;
        }
        if ends.is_empty() {
            return body;
        }
        let mut out = body;
        for end in ends {
            out.extend_from_slice(&end.to_le_bytes()[..size]);
        }
        out
    }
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
                align(&mut body, 0, element.alignment());
                body.extend(serialize(item));
                ends.push(body.len());
            }
            if element.fixed_size().is_some() {
                body
            } else {
                offsets(body, &ends)
            }
        }
        Value::Tuple(_) | Value::DictEntry(..) => {
            let items: Vec<&Value> = match value {
                Value::Tuple(items) => items.iter().collect(),
                Value::DictEntry(k, v) => vec![k, v],
                _ => unreachable!(),
            };
            let ty = value.ty();
            if items.is_empty() {
                return vec![0];
            }
            let mut body = Vec::new();
            let mut ends = Vec::new();
            for (i, item) in items.iter().enumerate() {
                let item_ty = item.ty();
                align(&mut body, 0, item_ty.alignment());
                body.extend(serialize(item));
                if item_ty.fixed_size().is_none() && i + 1 < items.len() {
                    ends.push(body.len());
                }
            }
            if ty.fixed_size().is_some() {
                align(&mut body, 0, ty.alignment());
                return body;
            }
            ends.reverse();
            offsets(body, &ends)
        }
    }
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
