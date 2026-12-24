//! GVDB, the hash-table file format of dconf databases, read the way
//! dconf's own reader does.
//!
//! A file starts with the signature `GVariant`, a version (0) and a pointer
//! to the root table. A table has a bloom filter, hash buckets and items;
//! each item has a name (its own part plus its parent's), a type and a
//! pointer to its data. Values (`v` items) are serialised GVariant
//! variants; a nested table (`H` item) is how dconf stores the locks of a
//! database, under `.locks`. Every structure is little-endian; a file whose
//! signature is byte-swapped holds values written with the other byte
//! order.

use std::collections::BTreeSet;

use crate::gvariant::{self, Value};

const SIGNATURE: [u32; 2] = [1_918_981_703, 1_953_390_953];
const HEADER_SIZE: usize = 24;
const ITEM_SIZE: usize = 24;

/// One table of a GVDB file.
#[derive(Debug, Clone, Copy)]
pub struct Table<'a> {
    data: &'a [u8],
    swapped: bool,
    bloom: usize,
    n_bloom: u32,
    bloom_shift: u32,
    buckets: usize,
    n_buckets: u32,
    items: usize,
    n_items: u32,
}

/// A raw item of a table.
#[derive(Debug, Clone, Copy)]
struct Item {
    hash: u32,
    parent: u32,
    key_start: u32,
    key_size: u16,
    kind: u8,
    start: u32,
    end: u32,
}

fn u32_at(data: &[u8], pos: usize) -> Option<u32> {
    Some(u32::from_le_bytes(data.get(pos..pos + 4)?.try_into().ok()?))
}

impl<'a> Table<'a> {
    /// Opens the root table of a file; `None` when the header is not a
    /// GVDB header.
    pub fn open(data: &'a [u8]) -> Option<Table<'a>> {
        if data.len() < HEADER_SIZE {
            return None;
        }
        let sig = [u32_at(data, 0)?, u32_at(data, 4)?];
        let version = u32_at(data, 8)?;
        let swapped = if sig == SIGNATURE {
            false
        } else if sig == [SIGNATURE[0].swap_bytes(), SIGNATURE[1].swap_bytes()] {
            true
        } else {
            return None;
        };
        if version != 0 {
            return None;
        }
        let (start, end) = (u32_at(data, 16)?, u32_at(data, 20)?);
        Some(Table::setup(data, swapped, start, end))
    }

    /// A table at a pointer; a pointer that does not make sense gives an
    /// empty table, as in dconf.
    fn setup(data: &'a [u8], swapped: bool, start: u32, end: u32) -> Table<'a> {
        let mut table = Table {
            data,
            swapped,
            bloom: 0,
            n_bloom: 0,
            bloom_shift: 0,
            buckets: 0,
            n_buckets: 0,
            items: 0,
            n_items: 0,
        };
        let Some((start, mut size)) = dereference(data, start, end, 4) else {
            return table;
        };
        if size < 8 {
            return table;
        }
        let raw_bloom = u32_at(data, start).unwrap_or(0);
        let n_buckets = u32_at(data, start + 4).unwrap_or(0);
        size -= 8;
        let n_bloom = raw_bloom & ((1 << 27) - 1);
        if n_bloom as usize * 4 > size {
            return table;
        }
        table.bloom = start + 8;
        table.n_bloom = n_bloom;
        table.bloom_shift = raw_bloom >> 27;
        size -= n_bloom as usize * 4;
        if n_buckets as usize * 4 > size {
            return table;
        }
        table.buckets = table.bloom + n_bloom as usize * 4;
        table.n_buckets = n_buckets;
        size -= n_buckets as usize * 4;
        if size % ITEM_SIZE != 0 {
            return table;
        }
        table.items = table.buckets + n_buckets as usize * 4;
        table.n_items = (size / ITEM_SIZE) as u32;
        table
    }

    fn item(&self, index: u32) -> Item {
        let pos = self.items + index as usize * ITEM_SIZE;
        let d = &self.data[pos..pos + ITEM_SIZE];
        let u32_le = |o: usize| u32::from_le_bytes(d[o..o + 4].try_into().expect("4 bytes"));
        Item {
            hash: u32_le(0),
            parent: u32_le(4),
            key_start: u32_le(8),
            key_size: u16::from_le_bytes([d[12], d[13]]),
            kind: d[14],
            start: u32_le(16),
            end: u32_le(20),
        }
    }

    fn bloom_word(&self, index: u32) -> u32 {
        u32_at(self.data, self.bloom + index as usize * 4).unwrap_or(0)
    }

    fn bucket(&self, index: u32) -> u32 {
        u32_at(self.data, self.buckets + index as usize * 4).unwrap_or(0)
    }

    fn bloom_filter(&self, hash: u32) -> bool {
        if self.n_bloom == 0 {
            return true;
        }
        let word = (hash / 32) % self.n_bloom;
        let mut mask = 1u32 << (hash & 31);
        mask |= 1u32 << ((hash >> self.bloom_shift) & 31);
        self.bloom_word(word) & mask == mask
    }

    /// Whether the item's full name (its parts up the parent chain) is
    /// `key`.
    fn check_name(&self, item: &Item, key: &[u8], depth: u32) -> bool {
        let start = item.key_start as usize;
        let size = usize::from(item.key_size);
        let Some(part) = self.data.get(start..start + size) else {
            return false;
        };
        if size > key.len() || depth > self.n_items {
            return false;
        }
        let rest = key.len() - size;
        if &key[rest..] != part {
            return false;
        }
        if rest == 0 && item.parent == u32::MAX {
            return true;
        }
        if item.parent < self.n_items && size > 0 {
            let parent = self.item(item.parent);
            return self.check_name(&parent, &key[..rest], depth + 1);
        }
        false
    }

    fn lookup(&self, key: &str, kind: u8) -> Option<Item> {
        if self.n_buckets == 0 || self.n_items == 0 {
            return None;
        }
        let key = key.as_bytes();
        let hash = key.iter().fold(5381u32, |h, &b| {
            h.wrapping_mul(33).wrapping_add(b as i8 as u32)
        });
        if !self.bloom_filter(hash) {
            return None;
        }
        let bucket = hash % self.n_buckets;
        let mut index = self.bucket(bucket);
        let last = if bucket == self.n_buckets - 1 {
            self.n_items
        } else {
            let next = self.bucket(bucket + 1);
            if next > self.n_items {
                self.n_items
            } else {
                next
            }
        };
        while index < last {
            let item = self.item(index);
            if item.hash == hash && self.check_name(&item, key, 0) && item.kind == kind {
                return Some(item);
            }
            index += 1;
        }
        None
    }

    /// The value stored under `key`, if any.
    pub fn value(&self, key: &str) -> Option<Value> {
        let item = self.lookup(key, b'v')?;
        let (start, size) = dereference(self.data, item.start, item.end, 8)?;
        Some(gvariant::from_variant_bytes(
            &self.data[start..start + size],
            self.swapped,
        ))
    }

    /// Whether a value is stored under `key`.
    pub fn has_value(&self, key: &str) -> bool {
        self.lookup(key, b'v')
            .and_then(|item| dereference(self.data, item.start, item.end, 8))
            .is_some()
    }

    /// The table stored under `key`, if any.
    pub fn table(&self, key: &str) -> Option<Table<'a>> {
        let item = self.lookup(key, b'H')?;
        Some(Table::setup(self.data, self.swapped, item.start, item.end))
    }

    /// Immediate names in a directory, with a trailing slash for subdirectories.
    ///
    /// Names may be stored whole or split across a chain of parent items.
    pub fn children(&self, directory: &str) -> BTreeSet<String> {
        (0..self.n_items)
            .filter_map(|index| self.name(index))
            .filter_map(|name| {
                let suffix = name.strip_prefix(directory)?;
                let length = suffix.find('/').map_or(suffix.len(), |slash| slash + 1);
                (length != 0).then(|| suffix[..length].to_owned())
            })
            .collect()
    }

    fn name(&self, mut index: u32) -> Option<String> {
        let mut parts = Vec::new();
        let mut length = 0usize;
        for _ in 0..self.n_items {
            let item = self.item(index);
            let start = item.key_start as usize;
            let end = start.checked_add(usize::from(item.key_size))?;
            let part = std::str::from_utf8(self.data.get(start..end)?).ok()?;
            length = length.checked_add(part.len())?;
            if length > self.data.len() {
                return None;
            }
            parts.push(part);
            if item.parent == u32::MAX {
                let mut name = String::with_capacity(length);
                name.extend(parts.into_iter().rev());
                return Some(name);
            }
            if item.parent >= self.n_items || part.is_empty() {
                return None;
            }
            index = item.parent;
        }
        None
    }
}

/// Checks a pointer: inside the file and aligned. Gives its start and size.
fn dereference(data: &[u8], start: u32, end: u32, alignment: u32) -> Option<(usize, usize)> {
    if start > end || end as usize > data.len() || start & (alignment - 1) != 0 {
        return None;
    }
    Some((start as usize, (end - start) as usize))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{gvdb, variant};

    #[test]
    fn values_and_locks_are_found_by_full_name() {
        let data = gvdb(
            &[
                ("/a/b", variant(&Value::String("x".into()))),
                ("/a/n", variant(&Value::Uint32(7))),
            ],
            &["/a/b"],
        );
        let table = Table::open(&data).unwrap();
        assert_eq!(table.value("/a/b"), Some(Value::String("x".into())));
        assert_eq!(table.value("/a/n"), Some(Value::Uint32(7)));
        assert_eq!(table.value("/a/c"), None);
        let locks = table.table(".locks").unwrap();
        assert!(locks.has_value("/a/b"));
        assert!(!locks.has_value("/a/n"));
    }

    #[test]
    fn other_files_are_not_tables() {
        assert!(Table::open(b"garbage that is not gvdb\n").is_none());
        assert!(Table::open(b"").is_none());
    }

    #[test]
    fn children_include_flat_and_parented_names_once() {
        let items = [
            raw("/a/", u32::MAX, "/a/", b'L', Vec::new()),
            raw("/a/device/", 0, "device/", b'L', Vec::new()),
            raw("/a/device/value", 1, "value", b'v', Vec::new()),
            raw(
                "/a/other/value",
                u32::MAX,
                "/a/other/value",
                b'v',
                Vec::new(),
            ),
            raw("/a/key", 0, "key", b'v', Vec::new()),
            raw("/a/invalid", 5, "cycle", b'L', Vec::new()),
        ];
        let data = file((0, &[]), &[0], &items, false, None);
        let table = Table::open(&data).unwrap();
        assert_eq!(
            table.children("/a/").into_iter().collect::<Vec<_>>(),
            ["device/", "key", "other/"]
        );
        assert_eq!(
            table.children("/a/device/").into_iter().collect::<Vec<_>>(),
            ["value"]
        );
        assert!(table.children("/elsewhere/").is_empty());
    }

    #[test]
    fn children_skip_names_with_malformed_parents() {
        let items = [
            raw("/panels/", u32::MAX, "/panels/", b'L', Vec::new()),
            raw("/panels/orphan", 17, "/panels/orphan", b'v', Vec::new()),
            raw("/panels/", 0, "", b'L', Vec::new()),
            raw("/panels/ghost", 2, "ghost", b'v', Vec::new()),
            raw("/panels/ready", 0, "ready", b'v', Vec::new()),
        ];
        let data = file((0, &[]), &[0], &items, false, None);
        let table = Table::open(&data).unwrap();
        assert_eq!(table.children("/panels/"), BTreeSet::from(["ready".into()]));
    }

    fn hash(key: &str) -> u32 {
        key.bytes().fold(5381u32, |h, b| {
            h.wrapping_mul(33).wrapping_add(b as i8 as u32)
        })
    }

    /// One raw item: hash, parent, own name part, kind and data.
    struct Raw {
        hash: u32,
        parent: u32,
        part: &'static str,
        kind: u8,
        data: Vec<u8>,
    }

    /// An item named `full` (its own part `part`) under `parent`.
    fn raw(full: &str, parent: u32, part: &'static str, kind: u8, data: Vec<u8>) -> Raw {
        Raw {
            hash: hash(full),
            parent,
            part,
            kind,
            data,
        }
    }

    /// A GVDB file with one root table: `bloom` (shift, words), `buckets`
    /// (first item of each) and `items`. `swapped` writes the signature of
    /// the other byte order; `table` changes the table's header and size
    /// before it is written: (bloom header, bucket count, extra bytes).
    fn file(
        bloom: (u32, &[u32]),
        buckets: &[u32],
        items: &[Raw],
        swapped: bool,
        table: Option<(u32, u32, usize)>,
    ) -> Vec<u8> {
        let sig = if swapped {
            [SIGNATURE[0].swap_bytes(), SIGNATURE[1].swap_bytes()]
        } else {
            SIGNATURE
        };
        let start = HEADER_SIZE;
        let size = 8 + bloom.1.len() * 4 + buckets.len() * 4 + items.len() * ITEM_SIZE;
        let (bloom_header, n_buckets, extra) = table.unwrap_or((
            (bloom.0 << 27) | bloom.1.len() as u32,
            buckets.len() as u32,
            0,
        ));
        let end = start + size + extra;
        let mut out = Vec::new();
        for word in [sig[0], sig[1], 0, 0, start as u32, end as u32] {
            out.extend_from_slice(&word.to_le_bytes());
        }
        out.extend_from_slice(&bloom_header.to_le_bytes());
        out.extend_from_slice(&n_buckets.to_le_bytes());
        for word in bloom.1.iter().chain(buckets) {
            out.extend_from_slice(&word.to_le_bytes());
        }
        let mut heap = vec![0u8; extra];
        let mut placed = Vec::new();
        let heap_start = end;
        for item in items {
            let key_start = heap_start + heap.len();
            heap.extend_from_slice(item.part.as_bytes());
            while (heap_start + heap.len()) % 8 != 0 {
                heap.push(0);
            }
            let data_start = heap_start + heap.len();
            heap.extend_from_slice(&item.data);
            placed.push((key_start, data_start, data_start + item.data.len()));
        }
        for (item, (key_start, data_start, data_end)) in items.iter().zip(placed) {
            for word in [item.hash, item.parent, key_start as u32] {
                out.extend_from_slice(&word.to_le_bytes());
            }
            out.extend_from_slice(&(item.part.len() as u16).to_le_bytes());
            out.extend_from_slice(&[item.kind, 0]);
            out.extend_from_slice(&(data_start as u32).to_le_bytes());
            out.extend_from_slice(&(data_end as u32).to_le_bytes());
        }
        out.truncate(start + size);
        out.extend(heap);
        out
    }

    /// The bloom filter words dconf writes for `keys` with `n` words and
    /// `shift`.
    fn bloom_words(keys: &[&str], n: u32, shift: u32) -> Vec<u32> {
        let mut words = vec![0u32; n as usize];
        for key in keys {
            let h = hash(key);
            words[((h / 32) % n) as usize] |= (1 << (h & 31)) | (1 << ((h >> shift) & 31));
        }
        words
    }

    #[test]
    fn names_are_followed_up_their_parents_through_buckets_and_the_bloom_filter() {
        let u = |n: u32| variant(&Value::Uint32(n));
        let items = [
            raw("/a/", u32::MAX, "/a/", b'L', Vec::new()),
            raw("/a/b", 0, "b", b'v', u(1)),
            raw("/a/c", 0, "c", b'v', u(2)),
            // The hash of /a/d under another name.
            raw("/a/d", 0, "x", b'v', u(3)),
            // A parent that is no item.
            raw("/a/e", 7, "e", b'v', u(4)),
            // A name part that is not in the file.
            Raw {
                hash: hash("/a/f"),
                parent: u32::MAX,
                part: "/a/f",
                kind: b'v',
                data: u(5),
            },
        ];
        let words = bloom_words(&["/a/", "/a/b", "/a/c", "/a/d", "/a/e", "/a/f"], 2, 5);
        let mut data = file((5, &words), &[0], &items, false, None);
        // Point the last item's name past the end of the file.
        let last = HEADER_SIZE + 8 + 2 * 4 + 4 + 5 * ITEM_SIZE;
        data[last + 8..last + 12].copy_from_slice(&u32::MAX.to_le_bytes());
        let table = Table::open(&data).unwrap();
        assert_eq!(table.value("/a/b"), Some(Value::Uint32(1)));
        assert_eq!(table.value("/a/c"), Some(Value::Uint32(2)));
        for absent in ["/a/d", "/a/e", "/a/f", "/a/", "/zz", "b"] {
            assert_eq!(table.value(absent), None, "{absent}");
        }
        assert!(table.table("/a/b").is_none());
    }

    #[test]
    fn a_bucket_past_the_items_ends_at_the_last_item() {
        // A key of the first of two buckets; the second bucket's first item
        // is past the items.
        let key = ["/j", "/k"].into_iter().find(|k| hash(k) % 2 == 0).unwrap();
        let items = [raw(key, u32::MAX, key, b'v', variant(&Value::Byte(9)))];
        let data = file((0, &[]), &[0, 5], &items, false, None);
        assert_eq!(Table::open(&data).unwrap().value(key), Some(Value::Byte(9)));
        // And a second bucket that starts at the end of the first.
        let data = file((0, &[]), &[0, 1], &items, false, None);
        assert_eq!(Table::open(&data).unwrap().value(key), Some(Value::Byte(9)));
    }

    #[test]
    fn a_name_longer_than_the_key_or_a_parent_loop_is_no_match() {
        let byte = variant(&Value::Byte(1));
        // An item with the hash of `k` but a longer name, and one whose
        // parent is itself.
        let long = Raw {
            hash: hash("k"),
            parent: u32::MAX,
            part: "longer",
            kind: b'v',
            data: byte.clone(),
        };
        let looping = Raw {
            hash: hash("aaaa"),
            parent: 1,
            part: "a",
            kind: b'v',
            data: byte,
        };
        let data = file((0, &[]), &[0], &[long, looping], false, None);
        let table = Table::open(&data).unwrap();
        assert_eq!(table.value("k"), None);
        assert_eq!(table.value("aaaa"), None);
    }

    #[test]
    fn a_swapped_signature_reads_values_of_the_other_byte_order() {
        let mut value = 7u32.to_be_bytes().to_vec();
        value.extend_from_slice(b"\0u");
        let data = file(
            (0, &[]),
            &[0],
            &[raw("/k", u32::MAX, "/k", b'v', value)],
            true,
            None,
        );
        assert_eq!(
            Table::open(&data).unwrap().value("/k"),
            Some(Value::Uint32(7))
        );
    }

    #[test]
    fn headers_and_tables_that_do_not_make_sense() {
        let items = [raw("/k", u32::MAX, "/k", b'v', variant(&Value::Byte(1)))];
        let good = file((0, &[]), &[0], &items, false, None);
        // Another version.
        let mut data = good.clone();
        data[8] = 1;
        assert!(Table::open(&data).is_none());
        // A root pointer past the end, a table smaller than its header, too
        // many bloom words, too many buckets, and a size that is no whole
        // number of items: each an empty table.
        let mut past = good.clone();
        past[20..24].copy_from_slice(&u32::MAX.to_le_bytes());
        let mut small = good.clone();
        small[20..24].copy_from_slice(&((HEADER_SIZE + 4) as u32).to_le_bytes());
        for data in [
            past,
            small,
            file((0, &[]), &[0], &items, false, Some((1000, 1, 0))),
            file((0, &[]), &[0], &items, false, Some((0, 1000, 0))),
            file((0, &[]), &[0], &items, false, Some((0, 1, 4))),
        ] {
            let table = Table::open(&data).unwrap();
            assert_eq!(table.value("/k"), None);
            assert!(!table.has_value("/k"));
        }
        // A value whose pointer is not aligned.
        let mut data = good;
        let item = HEADER_SIZE + 8 + 4;
        let start = u32::from_le_bytes(data[item + 16..item + 20].try_into().unwrap());
        data[item + 16..item + 20].copy_from_slice(&(start + 1).to_le_bytes());
        let table = Table::open(&data).unwrap();
        assert_eq!(table.value("/k"), None);
        assert!(!table.has_value("/k"));
    }
}
