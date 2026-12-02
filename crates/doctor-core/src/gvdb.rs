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
}
