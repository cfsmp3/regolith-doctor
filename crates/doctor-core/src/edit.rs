//! Byte-preserving edits of the files the fix engine changes.
//!
//! An edit never writes a file out again from a parsed form. It works out
//! [`Splice`]s, byte ranges replaced by new bytes, and every byte outside
//! them stays as it was: comments, blank lines, layout, a missing final
//! newline, bytes that are not valid UTF-8. The submodules know where
//! things are in each format:
//!
//! - [`sources`]: one-line and deb822 apt source entries;
//! - [`apt_conf`]: statements of apt configuration files;
//! - [`extended_states`]: stanzas of apt's `extended_states`.

pub mod apt_conf;
pub mod extended_states;
pub mod sources;

use std::ops::Range;

/// Bytes `range` of a file replaced by `with`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Splice {
    /// The bytes replaced; empty for an insertion.
    pub range: Range<usize>,
    /// What replaces them; empty for a deletion.
    pub with: Vec<u8>,
}

impl Splice {
    /// Replaces `range` by `with`.
    pub fn replace(range: Range<usize>, with: impl Into<Vec<u8>>) -> Self {
        Splice {
            range,
            with: with.into(),
        }
    }

    /// Deletes `range`.
    pub fn delete(range: Range<usize>) -> Self {
        Splice::replace(range, Vec::new())
    }

    /// Inserts `with` at `at`.
    pub fn insert(at: usize, with: impl Into<Vec<u8>>) -> Self {
        Splice::replace(at..at, with)
    }

    fn is_deletion(&self) -> bool {
        self.with.is_empty()
    }
}

/// Why an edit cannot be made.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum EditError {
    /// The line does not hold the entry the fix is about.
    #[error("line {0} holds no entry that can be edited")]
    NoEntry(u32),
    /// The entry does not hold what the fix expects.
    #[error("line {line}: {what}")]
    Mismatch {
        /// The entry's line.
        line: u32,
        /// What was expected.
        what: String,
    },
    /// Two edits of one file change the same bytes.
    #[error("two edits change the same bytes")]
    Overlap,
    /// The bytes an edit replaces are not the ones it was made for.
    #[error("the text the fix is about is no longer there")]
    Moved,
    /// A file that a fix moves aside is also edited, or moved elsewhere.
    #[error("a file that is moved aside cannot also be edited")]
    MovedAndEdited,
}

/// Applies splices to `bytes`. Overlapping deletions merge into one; a
/// change that lies inside a deletion goes with the deleted bytes (one fix
/// removes a line, another rewrites words of it), while an insertion at
/// either end of the deletion stays; any other overlap is an error.
/// Insertions at one offset keep their order.
pub fn apply(bytes: &[u8], mut splices: Vec<Splice>) -> Result<Vec<u8>, EditError> {
    let deletions: Vec<Range<usize>> = splices
        .iter()
        .filter(|s| s.is_deletion())
        .map(|s| s.range.clone())
        .collect();
    splices.retain(|s| {
        let Range { start, end } = s.range;
        s.is_deletion()
            || !deletions.iter().any(|d| {
                d.start <= start
                    && start <= end
                    && end <= d.end
                    && (start < end || (d.start < start && end < d.end))
            })
    });
    splices.sort_by_key(|s| (s.range.start, s.range.end));
    let mut merged: Vec<Splice> = Vec::with_capacity(splices.len());
    for splice in splices {
        if splice.range.end > bytes.len() || splice.range.start > splice.range.end {
            return Err(EditError::Overlap);
        }
        if let Some(last) = merged.last_mut() {
            // The same change asked for twice is made once.
            if splice == *last {
                continue;
            }
            if splice.range.start < last.range.end {
                if !(last.is_deletion() && splice.is_deletion()) {
                    return Err(EditError::Overlap);
                }
                last.range.end = last.range.end.max(splice.range.end);
                continue;
            }
        }
        merged.push(splice);
    }
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    for splice in merged {
        out.extend_from_slice(&bytes[at..splice.range.start]);
        out.extend_from_slice(&splice.with);
        at = splice.range.end;
    }
    out.extend_from_slice(&bytes[at..]);
    Ok(out)
}

/// Whether a byte separates words: space, tab, carriage return, vertical
/// tab or form feed.
pub(crate) fn is_blank(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\r' | 0x0b | 0x0c)
}

/// Whether `bytes` holds nothing but whitespace (newlines included).
pub fn is_whitespace(bytes: &[u8]) -> bool {
    bytes.iter().all(|&b| is_blank(b) || b == b'\n')
}

/// The lines of a file, numbered from 1, without their newlines.
pub(crate) struct Lines<'a> {
    bytes: &'a [u8],
    /// Offset where each line starts.
    starts: Vec<usize>,
}

impl<'a> Lines<'a> {
    pub(crate) fn new(bytes: &'a [u8]) -> Self {
        let mut starts = vec![0];
        starts.extend(
            bytes
                .iter()
                .enumerate()
                .filter(|&(_, &b)| b == b'\n')
                .map(|(i, _)| i + 1),
        );
        // A final newline ends the last line; it does not start another.
        if starts.len() > 1 && starts.last() == Some(&bytes.len()) {
            starts.pop();
        }
        if bytes.is_empty() {
            starts.clear();
        }
        Lines { bytes, starts }
    }

    /// Number of lines.
    pub(crate) fn count(&self) -> usize {
        self.starts.len()
    }

    /// Byte range of line `number` (1-based), without its newline.
    pub(crate) fn range(&self, number: usize) -> Range<usize> {
        let start = self.starts[number - 1];
        let end = match self.starts.get(number) {
            Some(next) => next - 1,
            None if self.bytes.ends_with(b"\n") => self.bytes.len() - 1,
            None => self.bytes.len(),
        };
        start..end
    }

    /// The bytes of line `number`, without its newline.
    pub(crate) fn get(&self, number: usize) -> &'a [u8] {
        &self.bytes[self.range(number)]
    }

    /// The range that deletes line `number` whole. Its newline goes with
    /// it; the last line of a file without a final newline takes the
    /// newline before it instead, so the file still ends without one.
    pub(crate) fn deletion(&self, number: usize) -> Range<usize> {
        let Range { start, end } = self.range(number);
        if end < self.bytes.len() {
            start..end + 1
        } else if start > 0 && !self.bytes.ends_with(b"\n") {
            start - 1..end
        } else {
            start..end
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splices_apply_and_deletions_merge() {
        let text = b"0123456789";
        let out = apply(
            text,
            vec![
                Splice::replace(8..9, "X"),
                Splice::delete(1..3),
                Splice::delete(2..4),
                Splice::insert(5, "+"),
            ],
        )
        .unwrap();
        assert_eq!(out, b"04+567X9");
        assert_eq!(
            apply(text, vec![Splice::replace(1..3, "a"), Splice::delete(2..4)]),
            Err(EditError::Overlap)
        );
        assert_eq!(
            apply(
                text,
                vec![Splice::replace(1..3, "a"), Splice::replace(1..3, "a")]
            )
            .unwrap(),
            b"0a3456789"
        );
    }

    #[test]
    fn a_deletion_takes_the_changes_inside_it() {
        // One fix removes a line, another rewrites words of it: the line
        // goes. An insertion at either end of the deletion stays, and a
        // change reaching past it is still an overlap.
        let text = b"keep\nold.a old.b\nkeep\n";
        let out = apply(
            text,
            vec![
                Splice::replace(5..8, "new"),
                Splice::delete(5..17),
                Splice::replace(11..14, "new"),
                Splice::insert(17, "+"),
                Splice::insert(5, "-"),
            ],
        )
        .unwrap();
        assert_eq!(out, b"keep\n-+keep\n");
        assert_eq!(
            apply(
                text,
                vec![Splice::delete(5..17), Splice::replace(16..19, "x")]
            ),
            Err(EditError::Overlap)
        );
    }

    #[test]
    fn lines_and_whole_line_deletions() {
        let lines = Lines::new(b"a\nbb\n");
        assert_eq!(lines.count(), 2);
        assert_eq!(lines.get(2), b"bb");
        assert_eq!(lines.deletion(2), 2..5);
        let lines = Lines::new(b"a\nbb");
        assert_eq!(lines.count(), 2);
        assert_eq!(lines.deletion(2), 1..4);
        assert_eq!(lines.deletion(1), 0..2);
        let lines = Lines::new(b"only");
        assert_eq!(lines.deletion(1), 0..4);
        assert_eq!(Lines::new(b"").count(), 0);
        assert_eq!(Lines::new(b"\n").count(), 1);
    }

    #[test]
    fn a_splice_outside_the_bytes_or_backwards_is_refused() {
        assert_eq!(
            apply(b"abc", vec![Splice::delete(2..4)]),
            Err(EditError::Overlap)
        );
        let backwards = Splice {
            range: Range { start: 2, end: 1 },
            with: Vec::new(),
        };
        assert_eq!(apply(b"abc", vec![backwards]), Err(EditError::Overlap));
    }
}
