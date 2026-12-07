//! A read-only reader for SQLite database files, enough to list the rows
//! of a table: the file header, table b-trees, overflow pages, the record
//! format and the write-ahead log.
//!
//! rpm keeps its database in SQLite (`rpmdb.sqlite`, in WAL mode), and
//! the doctor reads it without linking SQLite and without running rpm.
//! Only what that needs is here: rowid tables, read in rowid order.
//! Indexes, `WITHOUT ROWID` tables and anything that writes are not.
//!
//! The format is documented at <https://www.sqlite.org/fileformat2.html>.
//! A write-ahead log is applied the way a reader that opens the database
//! sees it: the frames whose salts match the log header and whose
//! checksums chain, up to the last commit frame among them.

use std::collections::{BTreeMap, BTreeSet};

/// Errors from reading a database.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    /// The bytes are not an SQLite database, or a structure in it is
    /// broken.
    #[error("not a valid SQLite database: {0}")]
    Malformed(String),
    /// The database has no rowid table of that name.
    #[error("no table `{0}`")]
    NoTable(String),
}

fn malformed(what: impl Into<String>) -> Error {
    Error::Malformed(what.into())
}

/// One value of a record.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    /// `NULL`.
    Null,
    /// An integer.
    Integer(i64),
    /// A floating point number.
    Real(f64),
    /// Text, as stored (UTF-8 for the databases this reads).
    Text(Vec<u8>),
    /// A blob.
    Blob(Vec<u8>),
}

impl Value {
    /// The text, when the value is text and valid UTF-8.
    pub fn as_text(&self) -> Option<&str> {
        match self {
            Value::Text(bytes) => std::str::from_utf8(bytes).ok(),
            _ => None,
        }
    }

    /// The bytes of a blob or a text value.
    pub fn as_bytes(&self) -> Option<&[u8]> {
        match self {
            Value::Blob(bytes) | Value::Text(bytes) => Some(bytes),
            _ => None,
        }
    }

    /// The integer, when the value is one.
    pub fn as_integer(&self) -> Option<i64> {
        match self {
            Value::Integer(n) => Some(*n),
            _ => None,
        }
    }
}

/// One row of a rowid table.
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    /// The rowid.
    pub rowid: i64,
    /// The record's values, in column order. An `INTEGER PRIMARY KEY`
    /// column is stored as `NULL`; its value is the rowid.
    pub values: Vec<Value>,
}

/// An opened database: the main file with the committed pages of its
/// write-ahead log laid over it.
#[derive(Debug, Clone)]
pub struct Database {
    main: Vec<u8>,
    page_size: usize,
    usable: usize,
    pages: u32,
    /// Committed log frames: page number → the page's bytes in `wal`.
    wal_pages: BTreeMap<u32, usize>,
    wal: Vec<u8>,
}

const HEADER: &[u8; 16] = b"SQLite format 3\0";
const WAL_HEADER: usize = 32;
const FRAME_HEADER: usize = 24;
/// Deepest b-tree followed; SQLite's own limit is 20.
const MAX_DEPTH: usize = 40;

fn be16(bytes: &[u8], at: usize) -> Option<usize> {
    Some(u16::from_be_bytes(bytes.get(at..at + 2)?.try_into().ok()?) as usize)
}

fn be32(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

/// An SQLite variable-length integer at `at`: the value and its length.
fn varint(bytes: &[u8], at: usize) -> Option<(u64, usize)> {
    let mut value: u64 = 0;
    for i in 0..8 {
        let byte = *bytes.get(at + i)?;
        value = (value << 7) | u64::from(byte & 0x7f);
        if byte & 0x80 == 0 {
            return Some((value, i + 1));
        }
    }
    // The ninth byte counts all its eight bits.
    let byte = *bytes.get(at + 8)?;
    Some(((value << 8) | u64::from(byte), 9))
}

impl Database {
    /// Opens a database from the bytes of its main file and, when there is
    /// one, of its write-ahead log (`<file>-wal`).
    pub fn open(main: Vec<u8>, wal: Option<Vec<u8>>) -> Result<Database, Error> {
        if main.len() < 100 || &main[..16] != HEADER {
            return Err(malformed("no SQLite header"));
        }
        let page_size = match be16(&main, 16).unwrap_or(0) {
            1 => 65536,
            n if n >= 512 && n.is_power_of_two() => n,
            n => return Err(malformed(format!("page size {n}"))),
        };
        let usable = page_size - usize::from(main[20]);
        if usable < 480 {
            return Err(malformed("usable page size below 480"));
        }
        let mut db = Database {
            pages: (main.len() / page_size) as u32,
            main,
            page_size,
            usable,
            wal_pages: BTreeMap::new(),
            wal: Vec::new(),
        };
        if let Some(wal) = wal {
            db.apply_wal(wal);
        }
        Ok(db)
    }

    /// Lays the committed frames of a write-ahead log over the main file.
    /// A log that does not belong to the database, or whose header is
    /// broken, is ignored, as SQLite ignores it.
    fn apply_wal(&mut self, wal: Vec<u8>) {
        let Some(magic) = be32(&wal, 0) else { return };
        let big_endian = match magic {
            0x377f_0682 => false,
            0x377f_0683 => true,
            _ => return,
        };
        if be32(&wal, 8).map(|n| n as usize) != Some(self.page_size) {
            return;
        }
        let word = |bytes: &[u8], at: usize| -> u32 {
            let b: [u8; 4] = bytes[at..at + 4].try_into().expect("four bytes");
            if big_endian {
                u32::from_be_bytes(b)
            } else {
                u32::from_le_bytes(b)
            }
        };
        let checksum = |bytes: &[u8], mut s: (u32, u32)| -> (u32, u32) {
            for at in (0..bytes.len()).step_by(8) {
                s.0 = s.0.wrapping_add(word(bytes, at)).wrapping_add(s.1);
                s.1 = s.1.wrapping_add(word(bytes, at + 4)).wrapping_add(s.0);
            }
            s
        };
        if wal.len() < WAL_HEADER {
            return;
        }
        let mut sum = checksum(&wal[..24], (0, 0));
        if Some(sum.0) != be32(&wal, 24) || Some(sum.1) != be32(&wal, 28) {
            return;
        }
        let salts = &wal[16..24];
        let frame = FRAME_HEADER + self.page_size;
        let mut pending: Vec<(u32, usize)> = Vec::new();
        let mut at = WAL_HEADER;
        while at + frame <= wal.len() {
            let header = &wal[at..at + FRAME_HEADER];
            if &header[8..16] != salts {
                break;
            }
            sum = checksum(&header[..8], sum);
            sum = checksum(&wal[at + FRAME_HEADER..at + frame], sum);
            if Some(sum.0) != be32(header, 16) || Some(sum.1) != be32(header, 20) {
                break;
            }
            let page = be32(header, 0).unwrap_or(0);
            pending.push((page, at + FRAME_HEADER));
            let size_after_commit = be32(header, 4).unwrap_or(0);
            if size_after_commit != 0 {
                self.wal_pages.extend(pending.drain(..));
                self.pages = size_after_commit;
            }
            at += frame;
        }
        self.wal = wal;
    }

    /// The bytes of page `number` (1-based).
    fn page(&self, number: u32) -> Result<&[u8], Error> {
        if number == 0 || number > self.pages {
            return Err(malformed(format!("page {number} out of range")));
        }
        if let Some(&at) = self.wal_pages.get(&number) {
            return Ok(&self.wal[at..at + self.page_size]);
        }
        let start = (number as usize - 1) * self.page_size;
        self.main
            .get(start..start + self.page_size)
            .ok_or_else(|| malformed(format!("page {number} beyond the end of the file")))
    }

    /// Every row of the rowid table whose b-tree starts at `root`, in
    /// rowid order.
    pub fn rows_at(&self, root: u32) -> Result<Vec<Row>, Error> {
        let mut rows = Vec::new();
        let mut seen = BTreeSet::new();
        self.walk(root, 0, &mut seen, &mut rows)?;
        Ok(rows)
    }

    fn walk(
        &self,
        number: u32,
        depth: usize,
        seen: &mut BTreeSet<u32>,
        rows: &mut Vec<Row>,
    ) -> Result<(), Error> {
        if depth > MAX_DEPTH || !seen.insert(number) {
            return Err(malformed(format!("b-tree loop at page {number}")));
        }
        let page = self.page(number)?;
        let h = if number == 1 { 100 } else { 0 };
        let bad = || malformed(format!("page {number} truncated"));
        let kind = *page.get(h).ok_or_else(bad)?;
        let cells = be16(page, h + 3).ok_or_else(bad)?;
        match kind {
            0x05 => {
                for i in 0..cells {
                    let cell = be16(page, h + 12 + 2 * i).ok_or_else(bad)?;
                    let child = be32(page, cell).ok_or_else(bad)?;
                    self.walk(child, depth + 1, seen, rows)?;
                }
                let right = be32(page, h + 8).ok_or_else(bad)?;
                self.walk(right, depth + 1, seen, rows)
            }
            0x0d => {
                for i in 0..cells {
                    let cell = be16(page, h + 8 + 2 * i).ok_or_else(bad)?;
                    rows.push(self.leaf_cell(page, cell).ok_or_else(bad)??);
                }
                Ok(())
            }
            other => Err(malformed(format!(
                "page {number} has type {other:#04x}, not a table b-tree page"
            ))),
        }
    }

    /// The row in the table leaf cell at `at`.
    fn leaf_cell(&self, page: &[u8], at: usize) -> Option<Result<Row, Error>> {
        let (size, n) = varint(page, at)?;
        let (rowid, m) = varint(page, at + n)?;
        let start = at + n + m;
        let size = usize::try_from(size).ok()?;
        let payload = match self.payload(page, start, size) {
            Ok(payload) => payload,
            Err(e) => return Some(Err(e)),
        };
        Some(record(&payload).map(|values| Row {
            rowid: rowid as i64,
            values,
        }))
    }

    /// A cell's payload of `size` bytes starting at `start`, its overflow
    /// pages followed.
    fn payload(&self, page: &[u8], start: usize, size: usize) -> Result<Vec<u8>, Error> {
        let u = self.usable;
        let max_local = u - 35;
        let local = if size <= max_local {
            size
        } else {
            let min_local = (u - 12) * 32 / 255 - 23;
            let k = min_local + (size - min_local) % (u - 4);
            if k <= max_local { k } else { min_local }
        };
        let bad = || malformed("cell beyond its page");
        let mut out = page.get(start..start + local).ok_or_else(bad)?.to_vec();
        if local == size {
            return Ok(out);
        }
        let mut next = be32(page, start + local).ok_or_else(bad)?;
        let mut seen = BTreeSet::new();
        while out.len() < size {
            if !seen.insert(next) {
                return Err(malformed("overflow chain loops"));
            }
            let overflow = self.page(next)?;
            let take = (size - out.len()).min(u - 4);
            out.extend_from_slice(&overflow[4..4 + take]);
            next = be32(overflow, 0).ok_or_else(bad)?;
        }
        Ok(out)
    }

    /// Every row of the rowid table `name`, in rowid order.
    pub fn table(&self, name: &str) -> Result<Vec<Row>, Error> {
        for row in self.rows_at(1)? {
            let text = |i: usize| row.values.get(i).and_then(Value::as_text);
            if text(0) == Some("table") && text(1) == Some(name) {
                let root = row
                    .values
                    .get(3)
                    .and_then(Value::as_integer)
                    .and_then(|n| u32::try_from(n).ok())
                    .filter(|&n| n != 0)
                    .ok_or_else(|| Error::NoTable(name.to_owned()))?;
                return self.rows_at(root);
            }
        }
        Err(Error::NoTable(name.to_owned()))
    }
}

/// The values of a record.
fn record(payload: &[u8]) -> Result<Vec<Value>, Error> {
    let bad = || malformed("record truncated");
    let (header_len, n) = varint(payload, 0).ok_or_else(bad)?;
    let header_len = usize::try_from(header_len).map_err(|_| bad())?;
    if header_len > payload.len() || header_len < n {
        return Err(bad());
    }
    let mut types = Vec::new();
    let mut at = n;
    while at < header_len {
        let (t, len) = varint(payload, at).ok_or_else(bad)?;
        types.push(t);
        at += len;
    }
    let mut body = header_len;
    let mut values = Vec::with_capacity(types.len());
    for t in types {
        let int = |len: usize, body: usize| -> Result<i64, Error> {
            let bytes = payload.get(body..body + len).ok_or_else(bad)?;
            let mut v: i64 = if bytes[0] & 0x80 != 0 { -1 } else { 0 };
            for &b in bytes {
                v = (v << 8) | i64::from(b);
            }
            Ok(v)
        };
        let (value, len) = match t {
            0 => (Value::Null, 0),
            1..=6 => {
                let len = [1, 2, 3, 4, 6, 8][t as usize - 1];
                (Value::Integer(int(len, body)?), len)
            }
            7 => {
                let bytes = payload.get(body..body + 8).ok_or_else(bad)?;
                let bits = u64::from_be_bytes(bytes.try_into().expect("eight bytes"));
                (Value::Real(f64::from_bits(bits)), 8)
            }
            8 => (Value::Integer(0), 0),
            9 => (Value::Integer(1), 0),
            10 | 11 => return Err(malformed(format!("reserved serial type {t}"))),
            _ => {
                let len = usize::try_from((t - 12) / 2).map_err(|_| bad())?;
                let bytes = payload.get(body..body + len).ok_or_else(bad)?.to_vec();
                if t % 2 == 0 {
                    (Value::Blob(bytes), len)
                } else {
                    (Value::Text(bytes), len)
                }
            }
        };
        values.push(value);
        body += len;
    }
    Ok(values)
}

// The builders are also test helpers of the rpm database for the crates
// that depend on this one (`testing` feature, see `testutil`).
#[cfg(any(test, feature = "testing"))]
#[allow(dead_code)]
pub(crate) mod tests {
    use super::*;

    /// Builds database files the way SQLite lays them out, for the tests of
    /// this module and of the rpm database.
    pub(crate) struct Builder {
        page_size: usize,
        pages: Vec<Vec<u8>>,
    }

    pub(crate) fn put_varint(out: &mut Vec<u8>, mut v: u64) {
        if v > 0x00ff_ffff_ffff_ffff {
            let mut bytes = vec![(v & 0xff) as u8];
            v >>= 8;
            for _ in 0..8 {
                bytes.push(((v & 0x7f) as u8) | 0x80);
                v >>= 7;
            }
            bytes.reverse();
            out.extend(bytes);
            return;
        }
        let mut bytes = vec![(v & 0x7f) as u8];
        v >>= 7;
        while v > 0 {
            bytes.push(((v & 0x7f) as u8) | 0x80);
            v >>= 7;
        }
        bytes.reverse();
        out.extend(bytes);
    }

    /// A record of the given values.
    pub(crate) fn encode(values: &[Value]) -> Vec<u8> {
        let mut types = Vec::new();
        let mut body = Vec::new();
        for value in values {
            match value {
                Value::Null => put_varint(&mut types, 0),
                Value::Integer(n) => {
                    put_varint(&mut types, 6);
                    body.extend(n.to_be_bytes());
                }
                Value::Real(f) => {
                    put_varint(&mut types, 7);
                    body.extend(f.to_bits().to_be_bytes());
                }
                Value::Text(t) => {
                    put_varint(&mut types, 13 + 2 * t.len() as u64);
                    body.extend(t);
                }
                Value::Blob(b) => {
                    put_varint(&mut types, 12 + 2 * b.len() as u64);
                    body.extend(b);
                }
            }
        }
        let mut out = Vec::new();
        let mut len = types.len() + 1;
        let mut header = Vec::new();
        put_varint(&mut header, len as u64);
        if header.len() + types.len() != len {
            len += 1;
            header.clear();
            put_varint(&mut header, len as u64);
        }
        out.extend(header);
        out.extend(types);
        out.extend(body);
        out
    }

    impl Builder {
        pub(crate) fn new(page_size: usize) -> Builder {
            Builder {
                page_size,
                pages: vec![vec![0; page_size]],
            }
        }

        fn alloc(&mut self) -> u32 {
            self.pages.push(vec![0; self.page_size]);
            self.pages.len() as u32
        }

        /// Writes the cell for `payload` with its overflow chain, as a
        /// table leaf cell.
        fn leaf_cell(&mut self, rowid: i64, payload: &[u8]) -> Vec<u8> {
            let u = self.page_size;
            let max_local = u - 35;
            let size = payload.len();
            let local = if size <= max_local {
                size
            } else {
                let min_local = (u - 12) * 32 / 255 - 23;
                let k = min_local + (size - min_local) % (u - 4);
                if k <= max_local { k } else { min_local }
            };
            let mut cell = Vec::new();
            put_varint(&mut cell, size as u64);
            put_varint(&mut cell, rowid as u64);
            cell.extend(&payload[..local]);
            if local < size {
                let chunks: Vec<&[u8]> = payload[local..].chunks(u - 4).collect();
                let numbers: Vec<u32> = chunks.iter().map(|_| self.alloc()).collect();
                cell.extend(numbers[0].to_be_bytes());
                for (i, chunk) in chunks.iter().enumerate() {
                    let next = numbers.get(i + 1).copied().unwrap_or(0);
                    let page = &mut self.pages[numbers[i] as usize - 1];
                    page[..4].copy_from_slice(&next.to_be_bytes());
                    page[4..4 + chunk.len()].copy_from_slice(chunk);
                }
            }
            cell
        }

        /// Lays cells out on page `number` as a b-tree page of `kind`.
        fn lay_out(&mut self, number: u32, kind: u8, cells: &[Vec<u8>], right: Option<u32>) {
            let h = if number == 1 { 100 } else { 0 };
            let page = &mut self.pages[number as usize - 1];
            page[h] = kind;
            page[h + 3..h + 5].copy_from_slice(&(cells.len() as u16).to_be_bytes());
            let pointers = h + if right.is_some() { 12 } else { 8 };
            if let Some(right) = right {
                page[h + 8..h + 12].copy_from_slice(&right.to_be_bytes());
            }
            let mut end = page.len();
            for (i, cell) in cells.iter().enumerate() {
                end -= cell.len();
                assert!(end >= pointers + 2 * cells.len(), "cells overflow the page");
                page[end..end + cell.len()].copy_from_slice(cell);
                page[pointers + 2 * i..pointers + 2 * i + 2]
                    .copy_from_slice(&(end as u16).to_be_bytes());
            }
            page[h + 5..h + 7].copy_from_slice(&(end as u16).to_be_bytes());
        }

        /// Writes a table of rows, `per_leaf` rows to a leaf page under one
        /// interior page when there is more than one leaf; its root page.
        pub(crate) fn table(&mut self, rows: &[(i64, Vec<Value>)], per_leaf: usize) -> u32 {
            let mut leaves = Vec::new();
            for chunk in rows.chunks(per_leaf.max(1)) {
                let number = self.alloc();
                let cells: Vec<Vec<u8>> = chunk
                    .iter()
                    .map(|(rowid, values)| self.leaf_cell(*rowid, &encode(values)))
                    .collect();
                self.lay_out(number, 0x0d, &cells, None);
                leaves.push((number, chunk.last().map_or(0, |r| r.0)));
            }
            if leaves.len() == 1 {
                return leaves[0].0;
            }
            let root = self.alloc();
            let (right, _) = leaves.pop().expect("two leaves");
            let cells: Vec<Vec<u8>> = leaves
                .iter()
                .map(|(child, key)| {
                    let mut cell = child.to_be_bytes().to_vec();
                    put_varint(&mut cell, *key as u64);
                    cell
                })
                .collect();
            self.lay_out(root, 0x05, &cells, Some(right));
            root
        }

        /// The file: page 1 holds the header and the schema of `tables`.
        pub(crate) fn finish(mut self, tables: &[(&str, u32)]) -> Vec<u8> {
            let cells: Vec<Vec<u8>> = tables
                .iter()
                .enumerate()
                .map(|(i, (name, root))| {
                    let values = [
                        Value::Text(b"table".to_vec()),
                        Value::Text(name.as_bytes().to_vec()),
                        Value::Text(name.as_bytes().to_vec()),
                        Value::Integer(i64::from(*root)),
                        Value::Text(format!("CREATE TABLE '{name}' (x)").into_bytes()),
                    ];
                    self.leaf_cell(i as i64 + 1, &encode(&values))
                })
                .collect();
            self.lay_out(1, 0x0d, &cells, None);
            let size = self.page_size;
            let page1 = &mut self.pages[0];
            page1[..16].copy_from_slice(HEADER);
            let field = if size == 65536 { 1 } else { size as u16 };
            page1[16..18].copy_from_slice(&field.to_be_bytes());
            page1[18] = 1;
            page1[19] = 1;
            page1[21] = 64;
            page1[22] = 32;
            page1[23] = 32;
            page1[56..60].copy_from_slice(&1u32.to_be_bytes());
            self.pages.concat()
        }
    }

    /// A write-ahead log holding `frames` (page number, page bytes,
    /// whether the frame commits), checksummed little-endian.
    pub(crate) fn wal(
        page_size: usize,
        frames: &[(u32, Vec<u8>, bool)],
        salts: [u8; 8],
    ) -> Vec<u8> {
        let sum = |bytes: &[u8], mut s: (u32, u32)| {
            for c in bytes.chunks(8) {
                let a = u32::from_le_bytes(c[..4].try_into().unwrap());
                let b = u32::from_le_bytes(c[4..].try_into().unwrap());
                s.0 = s.0.wrapping_add(a).wrapping_add(s.1);
                s.1 = s.1.wrapping_add(b).wrapping_add(s.0);
            }
            s
        };
        let mut out = Vec::new();
        out.extend(0x377f_0682u32.to_be_bytes());
        out.extend(3_007_000u32.to_be_bytes());
        out.extend((page_size as u32).to_be_bytes());
        out.extend(0u32.to_be_bytes());
        out.extend(salts);
        let mut s = sum(&out, (0, 0));
        out.extend(s.0.to_be_bytes());
        out.extend(s.1.to_be_bytes());
        for (page, bytes, commit) in frames {
            let mut header = Vec::new();
            header.extend(page.to_be_bytes());
            header.extend((if *commit { 1000u32 } else { 0 }).to_be_bytes());
            s = sum(&header, s);
            s = sum(bytes, s);
            header.extend(salts);
            header.extend(s.0.to_be_bytes());
            header.extend(s.1.to_be_bytes());
            out.extend(header);
            out.extend(bytes);
        }
        out
    }

    fn text(s: &str) -> Value {
        Value::Text(s.as_bytes().to_vec())
    }

    #[test]
    fn varints() {
        for v in [0u64, 1, 127, 128, 16383, 16384, 1 << 40, u64::MAX] {
            let mut out = Vec::new();
            put_varint(&mut out, v);
            assert_eq!(varint(&out, 0), Some((v, out.len())), "{v}");
        }
        assert_eq!(varint(&[0x81], 0), None);
    }

    #[test]
    fn rows_overflow_and_interior_pages() {
        let mut b = Builder::new(512);
        let big: Vec<u8> = (0..5000u32).map(|i| (i % 251) as u8).collect();
        let rows: Vec<(i64, Vec<Value>)> = (1..=7)
            .map(|i| {
                let blob = if i == 4 {
                    big.clone()
                } else {
                    vec![i as u8; 10]
                };
                (i, vec![Value::Null, Value::Blob(blob)])
            })
            .collect();
        let root = b.table(&rows, 2);
        let other = b.table(&[(1, vec![text("x"), Value::Integer(-2)])], 4);
        let db = Database::open(b.finish(&[("Packages", root), ("Other", other)]), None).unwrap();
        let read = db.table("Packages").unwrap();
        assert_eq!(read.len(), 7);
        assert_eq!(
            read.iter().map(|r| r.rowid).collect::<Vec<_>>(),
            (1..=7).collect::<Vec<_>>()
        );
        assert_eq!(read[3].values[1].as_bytes().unwrap(), &big[..]);
        assert_eq!(read[0].values[0], Value::Null);
        let other = db.table("Other").unwrap();
        assert_eq!(other[0].values, vec![text("x"), Value::Integer(-2)]);
        assert_eq!(db.table("Nope"), Err(Error::NoTable("Nope".into())));
    }

    #[test]
    fn rejects_what_is_not_a_database() {
        assert!(Database::open(b"hello".to_vec(), None).is_err());
        let mut bytes = Builder::new(512).finish(&[]);
        bytes[16..18].copy_from_slice(&700u16.to_be_bytes());
        assert!(Database::open(bytes, None).is_err());
    }

    #[test]
    fn loops_are_errors() {
        let mut b = Builder::new(512);
        let root = b.alloc();
        b.lay_out(root, 0x05, &[], Some(root));
        let db = Database::open(b.finish(&[("T", root)]), None).unwrap();
        assert!(matches!(db.table("T"), Err(Error::Malformed(_))));
    }

    #[test]
    fn committed_wal_frames_replace_pages() {
        let mut b = Builder::new(512);
        let root = b.table(&[(1, vec![text("old")])], 4);
        let main = b.finish(&[("T", root)]);
        let mut fresh = Builder::new(512);
        let new_root = fresh.table(&[(1, vec![text("new")])], 4);
        assert_eq!(new_root, root);
        let page = fresh.finish(&[("T", root)])[512..1024].to_vec();
        let mut uncommitted = Builder::new(512);
        uncommitted.table(&[(1, vec![text("later")])], 4);
        let later = uncommitted.finish(&[("T", root)])[512..1024].to_vec();
        let salts = [1, 2, 3, 4, 5, 6, 7, 8];
        let log = wal(
            512,
            &[(2, page.clone(), true), (2, later.clone(), false)],
            salts,
        );
        let db = Database::open(main.clone(), Some(log)).unwrap();
        assert_eq!(db.table("T").unwrap()[0].values, vec![text("new")]);
        // A frame with other salts (an older log generation) ends the log.
        let mut stale = wal(512, &[(2, page.clone(), true)], salts);
        stale[WAL_HEADER + 8] ^= 1;
        let db = Database::open(main.clone(), Some(stale)).unwrap();
        assert_eq!(db.table("T").unwrap()[0].values, vec![text("old")]);
        // A broken checksum ends it too.
        let mut broken = wal(512, &[(2, page, true)], salts);
        let last = broken.len() - 1;
        broken[last] ^= 1;
        let db = Database::open(main, Some(broken)).unwrap();
        assert_eq!(db.table("T").unwrap()[0].values, vec![text("old")]);
    }

    #[test]
    fn values_answer_only_for_their_own_kind() {
        let blob = Value::Blob(b"x".to_vec());
        assert_eq!(blob.as_text(), None);
        assert_eq!(blob.as_bytes(), Some(&b"x"[..]));
        assert_eq!(text("t").as_bytes(), Some(&b"t"[..]));
        assert_eq!(Value::Text(vec![0xff]).as_text(), None);
        assert_eq!(Value::Null.as_bytes(), None);
        assert_eq!(Value::Integer(3).as_integer(), Some(3));
        assert_eq!(Value::Real(1.5).as_integer(), None);
        assert_eq!(text("1").as_integer(), None);
    }

    #[test]
    fn page_sizes_and_reserved_bytes() {
        // 65536 is written as 1 in the header.
        let mut b = Builder::new(65536);
        let root = b.table(&[(1, vec![text("big pages")])], 4);
        let db = Database::open(b.finish(&[("T", root)]), None).unwrap();
        assert_eq!(db.table("T").unwrap()[0].values, vec![text("big pages")]);
        // Reserved bytes that leave fewer than 480 usable bytes a page.
        let mut bytes = Builder::new(512).finish(&[]);
        bytes[20] = 40;
        assert_eq!(
            Database::open(bytes.clone(), None).unwrap_err(),
            malformed("usable page size below 480")
        );
        bytes[20] = 32;
        assert!(Database::open(bytes, None).is_ok());
        // A header that is not SQLite's, at full length.
        let mut other = Builder::new(512).finish(&[]);
        other[0] = b's';
        assert!(Database::open(other, None).is_err());
    }

    /// A one-row table `T` in a 512-byte page database, and the bytes of
    /// its root page (page 2) with `new` as the row instead.
    fn one_row(old: &str, new: &str) -> (Vec<u8>, Vec<u8>) {
        let mut b = Builder::new(512);
        let root = b.table(&[(1, vec![text(old)])], 4);
        let main = b.finish(&[("T", root)]);
        let mut fresh = Builder::new(512);
        fresh.table(&[(1, vec![text(new)])], 4);
        let page = fresh.finish(&[("T", root)])[512..1024].to_vec();
        (main, page)
    }

    /// `wal` with big-endian checksums, as SQLite writes on a big-endian
    /// machine (magic 0x377f0683).
    fn wal_big_endian(page_size: usize, page: u32, bytes: &[u8], salts: [u8; 8]) -> Vec<u8> {
        let sum = |data: &[u8], mut s: (u32, u32)| {
            for c in data.chunks(8) {
                let a = u32::from_be_bytes(c[..4].try_into().unwrap());
                let b = u32::from_be_bytes(c[4..].try_into().unwrap());
                s.0 = s.0.wrapping_add(a).wrapping_add(s.1);
                s.1 = s.1.wrapping_add(b).wrapping_add(s.0);
            }
            s
        };
        let mut out = Vec::new();
        out.extend(0x377f_0683u32.to_be_bytes());
        out.extend(3_007_000u32.to_be_bytes());
        out.extend((page_size as u32).to_be_bytes());
        out.extend(0u32.to_be_bytes());
        out.extend(salts);
        let mut s = sum(&out, (0, 0));
        out.extend(s.0.to_be_bytes());
        out.extend(s.1.to_be_bytes());
        let mut header = Vec::new();
        header.extend(page.to_be_bytes());
        header.extend(2u32.to_be_bytes());
        s = sum(&header, s);
        s = sum(bytes, s);
        header.extend(salts);
        header.extend(s.0.to_be_bytes());
        header.extend(s.1.to_be_bytes());
        out.extend(header);
        out.extend(bytes);
        out
    }

    #[test]
    fn logs_of_big_endian_machines_apply_and_foreign_logs_do_not() {
        let (main, page) = one_row("old", "new");
        let salts = [9, 8, 7, 6, 5, 4, 3, 2];
        let rows = |log: Vec<u8>| {
            Database::open(main.clone(), Some(log))
                .unwrap()
                .table("T")
                .unwrap()[0]
                .values
                .clone()
        };
        assert_eq!(
            rows(wal_big_endian(512, 2, &page, salts)),
            vec![text("new")]
        );
        let good = wal(512, &[(2, page.clone(), true)], salts);
        assert_eq!(rows(good.clone()), vec![text("new")]);
        // Another magic number: not a log.
        let mut magic = good.clone();
        magic[3] = 0x84;
        assert_eq!(rows(magic), vec![text("old")]);
        // A log of a database with another page size.
        assert_eq!(
            rows(wal(
                1024,
                &[(2, [page.clone(), page.clone()].concat(), true)],
                salts
            )),
            vec![text("old")]
        );
        // A log cut inside its header, and one with a damaged header.
        assert_eq!(rows(good[..16].to_vec()), vec![text("old")]);
        let mut damaged = good.clone();
        damaged[12] ^= 1;
        assert_eq!(rows(damaged), vec![text("old")]);
        assert_eq!(rows(Vec::new()), vec![text("old")]);
    }

    #[test]
    fn pages_out_of_range_or_beyond_the_file() {
        let mut b = Builder::new(512);
        b.table(&[(1, vec![text("x")])], 4);
        let db = Database::open(b.finish(&[("Far", 99), ("Zero", 0)]), None).unwrap();
        assert_eq!(
            db.table("Far").unwrap_err(),
            malformed("page 99 out of range")
        );
        // A table whose root page is 0 is no table.
        assert_eq!(db.table("Zero").unwrap_err(), Error::NoTable("Zero".into()));
        // A committed frame that grows the database names pages the main
        // file does not hold.
        let (main, page) = one_row("old", "new");
        let mut grown = Builder::new(512);
        grown.table(&[(1, vec![text("new")])], 4);
        let schema = grown.finish(&[("T", 2), ("Gone", 7)])[..512].to_vec();
        let log = wal(512, &[(2, page, false), (1, schema, true)], [1; 8]);
        let db = Database::open(main, Some(log)).unwrap();
        assert_eq!(db.table("T").unwrap()[0].values, vec![text("new")]);
        assert_eq!(
            db.table("Gone").unwrap_err(),
            malformed("page 7 beyond the end of the file")
        );
    }

    #[test]
    fn damaged_pages_and_cells_are_errors() {
        // A root page that is not a table b-tree page (all zeros).
        let mut b = Builder::new(512);
        let empty = b.alloc();
        let db = Database::open(b.finish(&[("T", empty)]), None).unwrap();
        assert_eq!(
            db.table("T").unwrap_err(),
            malformed("page 2 has type 0x00, not a table b-tree page")
        );
        // A cell pointer so near the end of the page that the cell's
        // first field does not fit: an interior cell's child page number,
        // a leaf cell's varints.
        for (kind, pointer) in [(0x05u8, 12), (0x0d, 8)] {
            let mut b = Builder::new(512);
            let root = b.alloc();
            b.lay_out(root, kind, &[], Some(root));
            let mut bytes = b.finish(&[("T", root)]);
            bytes[512 + 3..512 + 5].copy_from_slice(&1u16.to_be_bytes());
            bytes[512 + pointer..512 + pointer + 2].copy_from_slice(&510u16.to_be_bytes());
            bytes[512 + 510] = 0x81;
            bytes[512 + 511] = 0x81;
            let db = Database::open(bytes, None).unwrap();
            assert_eq!(db.table("T").unwrap_err(), malformed("page 2 truncated"));
        }
        // A cell whose payload runs past its page: 127 bytes from offset
        // 502.
        let mut b = Builder::new(512);
        let root = b.table(&[(1, vec![text("abc")])], 4);
        let mut bytes = b.finish(&[("T", root)]);
        bytes[512 + 8..512 + 10].copy_from_slice(&500u16.to_be_bytes());
        bytes[512 + 500] = 0x7f;
        bytes[512 + 501] = 0x01;
        let db = Database::open(bytes, None).unwrap();
        assert_eq!(
            db.table("T").unwrap_err(),
            malformed("cell beyond its page")
        );
    }

    #[test]
    fn overflow_chains_that_loop_or_leave_the_file() {
        let big: Vec<u8> = (0..3000u32).map(|i| (i % 253) as u8).collect();
        let build = || {
            let mut b = Builder::new(512);
            let root = b.table(&[(1, vec![Value::Blob(big.clone())])], 1);
            (root, b.finish(&[("T", root)]))
        };
        let (root, bytes) = build();
        let db = Database::open(bytes.clone(), None).unwrap();
        assert_eq!(
            db.table("T").unwrap()[0].values[0].as_bytes().unwrap(),
            &big[..]
        );
        // The first overflow page is the page after the root; point its
        // next link at itself.
        let first = root as usize + 1;
        let mut looped = bytes.clone();
        looped[(first - 1) * 512..(first - 1) * 512 + 4]
            .copy_from_slice(&(first as u32).to_be_bytes());
        let db = Database::open(looped, None).unwrap();
        assert_eq!(
            db.table("T").unwrap_err(),
            malformed("overflow chain loops")
        );
        let mut gone = bytes;
        gone[(first - 1) * 512..(first - 1) * 512 + 4].copy_from_slice(&500u32.to_be_bytes());
        let db = Database::open(gone, None).unwrap();
        assert_eq!(
            db.table("T").unwrap_err(),
            malformed("page 500 out of range")
        );
    }

    #[test]
    fn payloads_split_at_the_minimum_local_size() {
        // With 512-byte pages a payload whose remainder does not fit keeps
        // only the minimum local part on its page.
        for size in [478usize, 600, 900, 1000] {
            let blob: Vec<u8> = (0..size).map(|i| (i % 7) as u8).collect();
            let mut b = Builder::new(512);
            let root = b.table(&[(1, vec![Value::Blob(blob.clone())])], 1);
            let db = Database::open(b.finish(&[("T", root)]), None).unwrap();
            assert_eq!(
                db.table("T").unwrap()[0].values[0].as_bytes().unwrap(),
                &blob[..],
                "{size}"
            );
        }
    }

    #[test]
    fn schema_rows_other_than_tables_are_passed_over() {
        let mut b = Builder::new(512);
        let root = b.table(&[(1, vec![text("x")])], 4);
        let mut bytes = b.finish(&[("Idx", root), ("T", root)]);
        // Turn the first schema row into an index of the same name.
        let at = bytes.windows(5).rposition(|w| w == b"table").unwrap();
        bytes[at..at + 5].copy_from_slice(b"index");
        let db = Database::open(bytes, None).unwrap();
        assert_eq!(db.table("Idx").unwrap_err(), Error::NoTable("Idx".into()));
        assert_eq!(db.table("T").unwrap()[0].values, vec![text("x")]);
    }

    #[test]
    fn record_serial_types() {
        // header: length 6; types: real, 0, 1, int8, null; body.
        let mut payload = vec![6, 7, 8, 9, 1, 0];
        payload.extend(2.5f64.to_bits().to_be_bytes());
        payload.push(0xfe);
        assert_eq!(
            record(&payload).unwrap(),
            vec![
                Value::Real(2.5),
                Value::Integer(0),
                Value::Integer(1),
                Value::Integer(-2),
                Value::Null
            ]
        );
        for reserved in [10u8, 11] {
            assert_eq!(
                record(&[2, reserved]).unwrap_err(),
                malformed(format!("reserved serial type {reserved}"))
            );
        }
        // A header longer than the payload, or shorter than its own length.
        assert_eq!(record(&[9, 1]).unwrap_err(), malformed("record truncated"));
        assert_eq!(record(&[0]).unwrap_err(), malformed("record truncated"));
        // A real cut short, and a text running past the payload.
        assert_eq!(
            record(&[2, 7, 0, 0]).unwrap_err(),
            malformed("record truncated")
        );
        assert_eq!(
            record(&[2, 21, b'a']).unwrap_err(),
            malformed("record truncated")
        );
        assert_eq!(record(&[]).unwrap_err(), malformed("record truncated"));
    }

    #[test]
    fn a_real_rpm_database_written_by_rpm() {
        // rpm 6.0 of Fedora 44 installing three small packages into an
        // empty root (`rpm --root … --initdb`, `rpm --root … -i`), the WAL
        // checkpointed into the main file: every one of rpm's tables, the
        // index b-trees included, is in the file.
        let bytes = include_bytes!("../../../tests/fixtures/rpmdb/fedora-44/rpmdb.sqlite");
        let db = Database::open(bytes.to_vec(), None).unwrap();
        let packages = db.table("Packages").unwrap();
        assert_eq!(packages.len(), 3);
        assert!(
            packages
                .iter()
                .all(|row| row.values[1].as_bytes().is_some())
        );
        // An index table rpm keeps beside the headers.
        assert!(db.table("Name").is_ok());
    }
}
