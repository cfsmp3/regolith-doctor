//! systemd's journal files, read without journalctl.
//!
//! A journal file is a header followed by objects, each starting with its
//! type, flags and size and aligned to 8 bytes (systemd's
//! `JOURNAL_FILE_FORMAT`). Every distinct `FIELD=value` payload is a data
//! object; a field object chains the data objects of one field name; an
//! entry object lists the data objects of one log entry; a data object
//! lists the entries that hold it, the first directly and the others in a
//! chain of entry arrays.
//!
//! [`matching`] finds the entries holding one exact `FIELD=value`, as
//! `journalctl FIELD=value` does: it walks the field hash table to the
//! field, the field's data objects to the value, and that value's entries,
//! then reads the wanted fields of each entry. Only small parts of the
//! file are read, so a journal of hundreds of MiB costs a few hundred
//! reads. Both layouts are read: the regular one and the compact one
//! systemd writes since version 252. Payloads that journald compressed
//! (large values only) are passed over, which never touches the short
//! fields the doctor reads.
//!
//! A file whose header is not a journal's, that uses a feature this
//! reader does not know, or whose objects do not hold together (a file
//! being written can end in a half-written object) yields what was read
//! before the problem.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};

const SIGNATURE: &[u8; 8] = b"LPKSHHRH";

const OBJECT_DATA: u8 = 1;
const OBJECT_FIELD: u8 = 2;
const OBJECT_ENTRY: u8 = 3;
const OBJECT_ENTRY_ARRAY: u8 = 6;

/// Compression flags of a data object: XZ, LZ4 and ZSTD.
const OBJECT_COMPRESSED: u8 = 1 | 2 | 4;

/// `HEADER_INCOMPATIBLE_COMPACT`.
const INCOMPATIBLE_COMPACT: u32 = 1 << 4;
/// Every incompatible flag this reader knows: the compression ones, the
/// keyed hash and the compact layout.
const INCOMPATIBLE_KNOWN: u32 = 1 | 2 | 4 | 8 | INCOMPATIBLE_COMPACT;

/// Most objects one lookup visits, so that a damaged file whose chains
/// loop cannot keep the reader busy.
const MAX_STEPS: usize = 1_000_000;

/// Longest payload read in full; a longer one is passed over.
const MAX_PAYLOAD: u64 = 64 * 1024;

/// One entry: when it was written and the wanted fields it holds, in the
/// entry's order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// `__REALTIME_TIMESTAMP`: microseconds since the Unix epoch.
    pub realtime: u64,
    /// `(name, value)` of the wanted fields.
    pub fields: Vec<(String, String)>,
}

impl Entry {
    /// The value of a field, when the entry holds it.
    pub fn field(&self, name: &str) -> Option<&str> {
        self.fields
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }
}

/// Random access to one journal file.
struct Reader {
    file: File,
    len: u64,
    compact: bool,
    steps: usize,
}

fn invalid(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what.to_owned())
}

impl Reader {
    fn bytes(&mut self, at: u64, n: u64) -> io::Result<Vec<u8>> {
        if at.checked_add(n).is_none_or(|end| end > self.len) {
            return Err(invalid("read past the end of the file"));
        }
        self.steps += 1;
        if self.steps > MAX_STEPS {
            return Err(invalid("too many objects"));
        }
        let mut buf = vec![0; n as usize];
        self.file.seek(SeekFrom::Start(at))?;
        self.file.read_exact(&mut buf)?;
        Ok(buf)
    }

    /// An object's flags, size and the first `fixed` bytes of it (header
    /// included), checking its place and type.
    fn object(&mut self, at: u64, kind: u8, fixed: u64) -> io::Result<(u8, u64, Vec<u8>)> {
        if at == 0 || at % 8 != 0 {
            return Err(invalid("misplaced object"));
        }
        let head = self.bytes(at, fixed)?;
        let size = le64(&head, 8);
        if head[0] != kind || size < fixed {
            return Err(invalid("unexpected object"));
        }
        Ok((head[1], size, head))
    }

    /// The payload of a data object, or `None` when it is compressed or
    /// longer than `limit`.
    fn data(&mut self, at: u64, limit: u64) -> io::Result<Option<Vec<u8>>> {
        let fixed = if self.compact { 72 } else { 64 };
        let (flags, size, _) = self.object(at, OBJECT_DATA, fixed)?;
        let len = size - fixed;
        if flags & OBJECT_COMPRESSED != 0 || len > limit {
            return Ok(None);
        }
        self.bytes(at + fixed, len).map(Some)
    }

    /// The entries of a data object, in the order the journal lists them.
    fn entries_of(&mut self, data: u64) -> io::Result<Vec<u64>> {
        let (_, _, head) = self.object(data, OBJECT_DATA, 64)?;
        let first = le64(&head, 40);
        let mut array = le64(&head, 48);
        let total = le64(&head, 56);
        let mut out = Vec::new();
        if first != 0 {
            out.push(first);
        }
        let width: u64 = if self.compact { 4 } else { 8 };
        while array != 0 && (out.len() as u64) < total {
            let (_, size, head) = self.object(array, OBJECT_ENTRY_ARRAY, 24)?;
            let items = self.bytes(array + 24, (size - 24) / width * width)?;
            for item in items.chunks_exact(width as usize) {
                let offset = if self.compact {
                    u64::from(u32::from_le_bytes(item.try_into().expect("4 bytes")))
                } else {
                    le64(item, 0)
                };
                if offset == 0 || out.len() as u64 >= total {
                    break;
                }
                out.push(offset);
            }
            array = le64(&head, 16);
        }
        Ok(out)
    }

    /// When an entry was written and the wanted fields it holds.
    fn entry(&mut self, at: u64, wanted: &[&str]) -> io::Result<Entry> {
        let (_, size, head) = self.object(at, OBJECT_ENTRY, 64)?;
        let realtime = le64(&head, 24);
        let width: u64 = if self.compact { 4 } else { 16 };
        let items = self.bytes(at + 64, (size - 64) / width * width)?;
        let mut fields = Vec::new();
        for item in items.chunks_exact(width as usize) {
            let data = if self.compact {
                u64::from(u32::from_le_bytes(item.try_into().expect("4 bytes")))
            } else {
                le64(item, 0)
            };
            // Read the start of the payload to see its field name first.
            let Some(start) = self.data(data, MAX_PAYLOAD).ok().flatten() else {
                continue;
            };
            let Some(eq) = start.iter().position(|&b| b == b'=') else {
                continue;
            };
            let name = String::from_utf8_lossy(&start[..eq]);
            if wanted.contains(&name.as_ref()) {
                fields.push((
                    name.into_owned(),
                    String::from_utf8_lossy(&start[eq + 1..]).into_owned(),
                ));
            }
        }
        Ok(Entry { realtime, fields })
    }
}

fn le64(bytes: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(bytes[at..at + 8].try_into().expect("8 bytes"))
}

fn le32(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at..at + 4].try_into().expect("4 bytes"))
}

/// The entries of a journal file holding exactly `field=value`, oldest
/// first, each with the `wanted` fields it holds. A file that is not a
/// journal, or not one this reader understands, has none; I/O errors other
/// than a damaged file are returned.
pub fn matching(file: File, field: &str, value: &str, wanted: &[&str]) -> io::Result<Vec<Entry>> {
    let len = file.metadata()?.len();
    let mut reader = Reader {
        file,
        len,
        compact: false,
        steps: 0,
    };
    let mut out = Vec::new();
    match search(&mut reader, field, value, wanted, &mut out) {
        Ok(()) => {}
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::InvalidData | io::ErrorKind::UnexpectedEof
            ) => {}
        Err(e) => return Err(e),
    }
    out.sort_by_key(|e| e.realtime);
    Ok(out)
}

fn search(
    reader: &mut Reader,
    field: &str,
    value: &str,
    wanted: &[&str],
    out: &mut Vec<Entry>,
) -> io::Result<()> {
    let header = reader.bytes(0, 144)?;
    if &header[..8] != SIGNATURE {
        return Ok(());
    }
    let incompatible = le32(&header, 12);
    if incompatible & !INCOMPATIBLE_KNOWN != 0 {
        return Ok(());
    }
    reader.compact = incompatible & INCOMPATIBLE_COMPACT != 0;
    let table = le64(&header, 120);
    let buckets = le64(&header, 128) / 16;
    let heads = reader.bytes(table, buckets * 16)?;
    // The field object: walk every bucket's chain, so that no hash
    // function is needed.
    let mut head_data = None;
    'buckets: for bucket in heads.chunks_exact(16) {
        let mut at = le64(bucket, 0);
        while at != 0 {
            let (_, size, fixed) = reader.object(at, OBJECT_FIELD, 40)?;
            let name = reader.bytes(at + 40, size - 40)?;
            if name == field.as_bytes() {
                head_data = Some(le64(&fixed, 32));
                break 'buckets;
            }
            at = le64(&fixed, 24);
        }
    }
    let Some(mut at) = head_data else {
        return Ok(());
    };
    let payload = format!("{field}={value}");
    while at != 0 {
        let (_, _, fixed) = reader.object(at, OBJECT_DATA, 64)?;
        if reader.data(at, payload.len() as u64)?.as_deref() == Some(payload.as_bytes()) {
            for entry in reader.entries_of(at)? {
                out.push(reader.entry(entry, wanted)?);
            }
            return Ok(());
        }
        at = le64(&fixed, 32);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{TempTree, journal_file};

    fn entries(compact: bool) -> Vec<(u64, Vec<(&'static str, String)>)> {
        let mut out = vec![(
            900,
            vec![
                ("MESSAGE_ID", "39f53479d3a045ac8e11786248231fbf".to_owned()),
                ("COREDUMP_EXE", "/usr/bin/i3".to_owned()),
            ],
        )];
        for (i, exe) in ["/usr/bin/i3", "/usr/bin/foot", "/usr/bin/i3"]
            .iter()
            .enumerate()
        {
            out.push((
                1_000 + i as u64,
                vec![
                    ("MESSAGE_ID", "fc2e22bc6ee647b6b90729ab34a250b1".to_owned()),
                    ("COREDUMP_EXE", exe.to_string()),
                    ("COREDUMP_PID", format!("{}", 100 + i)),
                    ("MESSAGE", "x".repeat(if compact { 40 } else { 10 })),
                ],
            ));
        }
        out
    }

    #[test]
    fn finds_the_entries_of_one_value_in_both_layouts() {
        for compact in [false, true] {
            let tree = TempTree::new();
            tree.file("/j", journal_file(&entries(compact), compact, &[]));
            let file = File::open(tree.path("/j")).unwrap();
            let found = matching(
                file,
                "MESSAGE_ID",
                "fc2e22bc6ee647b6b90729ab34a250b1",
                &["COREDUMP_EXE", "COREDUMP_PID"],
            )
            .unwrap();
            let got: Vec<(u64, Option<&str>, Option<&str>)> = found
                .iter()
                .map(|e| (e.realtime, e.field("COREDUMP_EXE"), e.field("COREDUMP_PID")))
                .collect();
            assert_eq!(
                got,
                [
                    (1000, Some("/usr/bin/i3"), Some("100")),
                    (1001, Some("/usr/bin/foot"), Some("101")),
                    (1002, Some("/usr/bin/i3"), Some("102")),
                ],
                "compact: {compact}"
            );
            assert_eq!(found[0].field("MESSAGE"), None);
            let none = matching(
                File::open(tree.path("/j")).unwrap(),
                "MESSAGE_ID",
                "00000000000000000000000000000000",
                &[],
            )
            .unwrap();
            assert!(none.is_empty());
        }
    }

    #[test]
    fn compressed_payloads_are_passed_over() {
        let tree = TempTree::new();
        tree.file(
            "/j",
            journal_file(&entries(true), true, &["COREDUMP_PID=101"]),
        );
        let found = matching(
            File::open(tree.path("/j")).unwrap(),
            "MESSAGE_ID",
            "fc2e22bc6ee647b6b90729ab34a250b1",
            &["COREDUMP_PID"],
        )
        .unwrap();
        let pids: Vec<Option<&str>> = found.iter().map(|e| e.field("COREDUMP_PID")).collect();
        assert_eq!(pids, [Some("100"), None, Some("102")]);
    }

    #[test]
    fn other_files_and_damaged_journals_give_nothing_or_what_was_read() {
        let tree = TempTree::new();
        tree.file("/text", "not a journal at all, but long enough to hold a journal header of one hundred and forty-four bytes ................");
        tree.file("/short", "LPKSHHRH");
        for name in ["/text", "/short"] {
            let found = matching(File::open(tree.path(name)).unwrap(), "A", "b", &[]).unwrap();
            assert!(found.is_empty(), "{name}");
        }
        // An unknown incompatible flag.
        let mut bytes = journal_file(&entries(false), false, &[]);
        bytes[12] |= 0x80;
        tree.file("/future", &bytes);
        let found = matching(
            File::open(tree.path("/future")).unwrap(),
            "MESSAGE_ID",
            "fc2e22bc6ee647b6b90729ab34a250b1",
            &[],
        )
        .unwrap();
        assert!(found.is_empty());
        // Cut short in the middle of its objects.
        let bytes = journal_file(&entries(false), false, &[]);
        tree.file("/cut", &bytes[..bytes.len() - 40]);
        let found = matching(
            File::open(tree.path("/cut")).unwrap(),
            "MESSAGE_ID",
            "fc2e22bc6ee647b6b90729ab34a250b1",
            &["COREDUMP_PID"],
        )
        .unwrap();
        // The last entry is cut; the two before it are read.
        assert_eq!(found.len(), 2);
    }
}
