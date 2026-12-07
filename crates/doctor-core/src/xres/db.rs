//! Resource databases: how each session reads preprocessed lines and what
//! it keeps.
//!
//! - [`Grammar::Xrdb`] (the i3 session): a line whose first character
//!   after blanks is `!` is a comment, a line without `:` is ignored, and
//!   `name: value`
//!   stores `value` (leading blanks removed) under `name` (blanks at its
//!   edges removed), whatever characters the name holds.
//! - [`Grammar::Trawl`] (the sway session): every line is cut at its first
//!   `:`, both halves are trimmed of whitespace (Unicode whitespace, as
//!   Rust's `str::trim`), and the pair is kept only when the key is made of
//!   `[A-Za-z0-9._-]`. When the preprocessed file is not valid UTF-8, none
//!   of it is kept.
//!
//! A [`Database`] merges the definitions of several files in order; a
//! later definition of an entry replaces the earlier one, which is kept
//! as overridden.

use std::collections::BTreeMap;

use super::cpp::Output;

/// One resource line that set an entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Definition {
    /// The entry's name (for X11, a name pattern).
    pub name: Vec<u8>,
    /// Its value as stored.
    pub value: Vec<u8>,
    /// The file the line starts in, as a path inside the root.
    pub path: String,
    /// The physical line it starts on.
    pub line: u32,
}

/// The line grammar of a session's loader.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Grammar {
    /// xrdb's, for the i3 session.
    Xrdb,
    /// trawld's, for the sway session.
    Trawl,
}

/// A line the grammar passed over, as the checks need it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dropped {
    /// The text of the line.
    pub text: Vec<u8>,
    /// Where it starts.
    pub path: String,
    /// Its physical line.
    pub line: u32,
    /// Why.
    pub why: DropReason,
}

/// Why a line set nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DropReason {
    /// It has no `:`.
    NoColon,
    /// trawl's key rule rejects the name.
    BadKey,
}

/// What a grammar makes of one preprocessed file.
#[derive(Debug, Clone, Default)]
pub struct Parsed {
    /// The definitions, in order.
    pub definitions: Vec<Definition>,
    /// Lines that set nothing (comments and blank lines aside).
    pub dropped: Vec<Dropped>,
    /// trawl dropped the whole file because it is not valid UTF-8.
    pub invalid_utf8: bool,
}

/// Whether a byte is a blank for xrdb.
fn is_blank(b: u8) -> bool {
    b == b' ' || b == b'\t'
}

fn trim_blanks(mut bytes: &[u8]) -> &[u8] {
    while let [first, rest @ ..] = bytes {
        if !is_blank(*first) {
            break;
        }
        bytes = rest;
    }
    while let [rest @ .., last] = bytes {
        if !is_blank(*last) {
            break;
        }
        bytes = rest;
    }
    bytes
}

/// Whether trawl accepts a key.
pub fn is_trawl_key(key: &[u8]) -> bool {
    !key.is_empty()
        && key
            .iter()
            .all(|&b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// Reads a preprocessor output with a session's grammar.
pub fn parse(output: &Output, grammar: Grammar) -> Parsed {
    let mut parsed = Parsed::default();
    if grammar == Grammar::Trawl
        && output
            .lines
            .iter()
            .any(|l| std::str::from_utf8(&l.text).is_err())
    {
        parsed.invalid_utf8 = true;
        return parsed;
    }
    for line in &output.lines {
        let path = output.path(line.origin).to_owned();
        let at = line.origin.line;
        let drop = |why| Dropped {
            text: line.text.clone(),
            path: path.clone(),
            line: at,
            why,
        };
        match grammar {
            Grammar::Xrdb => {
                // xrdb itself stores an indented `!` line, but every later
                // merge re-reads the database and drops it as a comment,
                // and so does Xlib; the session always merges again.
                if line.text.first() == Some(&b'!') {
                    continue;
                }
                let Some(colon) = line.text.iter().position(|&b| b == b':') else {
                    parsed.dropped.push(drop(DropReason::NoColon));
                    continue;
                };
                let name = trim_blanks(&line.text[..colon]);
                let mut value = &line.text[colon + 1..];
                while let [first, rest @ ..] = value {
                    if !is_blank(*first) {
                        break;
                    }
                    value = rest;
                }
                parsed.definitions.push(Definition {
                    name: name.to_vec(),
                    value: value.to_vec(),
                    path,
                    line: at,
                });
            }
            Grammar::Trawl => {
                // Valid UTF-8, checked above.
                let text = String::from_utf8_lossy(&line.text);
                let Some((key, value)) = text.split_once(':') else {
                    parsed.dropped.push(drop(DropReason::NoColon));
                    continue;
                };
                let key = key.trim();
                if !is_trawl_key(key.as_bytes()) {
                    parsed.dropped.push(drop(DropReason::BadKey));
                    continue;
                }
                parsed.definitions.push(Definition {
                    name: key.as_bytes().to_vec(),
                    value: value.trim().as_bytes().to_vec(),
                    path,
                    line: at,
                });
            }
        }
    }
    parsed
}

/// An entry of a database.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// The definition in effect.
    pub definition: Definition,
    /// Earlier definitions it replaced, in merge order, every time one
    /// was replaced.
    pub replaced: Vec<Definition>,
}

impl Entry {
    /// The earlier definitions this entry replaced, in merge order, each
    /// listed once and none that is the definition in effect itself (a
    /// file merged twice defines the same lines twice). A definition is
    /// its file and line: the value is not compared, because the
    /// workspace quote rewrite changes only the copy in effect.
    pub fn overridden(&self) -> Vec<&Definition> {
        let same = |a: &Definition, b: &Definition| a.path == b.path && a.line == b.line;
        let mut out: Vec<&Definition> = Vec::new();
        for def in &self.replaced {
            if !same(def, &self.definition) && !out.iter().any(|seen| same(seen, def)) {
                out.push(def);
            }
        }
        out
    }
}

/// A resource database built by merging files.
#[derive(Debug, Clone, Default)]
pub struct Database {
    entries: BTreeMap<Vec<u8>, Entry>,
}

impl Database {
    /// Merges definitions in order: each replaces an entry of the same name.
    pub fn merge(&mut self, definitions: &[Definition]) {
        for def in definitions {
            match self.entries.get_mut(&def.name) {
                Some(entry) => {
                    let old = std::mem::replace(&mut entry.definition, def.clone());
                    entry.replaced.push(old);
                }
                None => {
                    self.entries.insert(
                        def.name.clone(),
                        Entry {
                            definition: def.clone(),
                            replaced: Vec::new(),
                        },
                    );
                }
            }
        }
    }

    /// The entry stored under exactly this name.
    pub fn get(&self, name: &[u8]) -> Option<&Entry> {
        self.entries.get(name)
    }

    /// Every entry, by name in byte order.
    pub fn entries(&self) -> impl Iterator<Item = &Entry> {
        self.entries.values()
    }

    /// Changes values in place: `f` gets each entry's name and value and
    /// returns the new value when it changes it.
    pub fn rewrite(&mut self, mut f: impl FnMut(&[u8], &[u8]) -> Option<Vec<u8>>) {
        for entry in self.entries.values_mut() {
            if let Some(value) = f(&entry.definition.name, &entry.definition.value) {
                entry.definition.value = value;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rootfs::RootFs;
    use crate::testutil::TempTree;
    use crate::xres::cpp::{self, Layout, Options};

    fn parse_text(text: &[u8], grammar: Grammar) -> Parsed {
        let tree = TempTree::new();
        let fs = RootFs::new(tree.root()).unwrap();
        let layout = match grammar {
            Grammar::Xrdb => Layout::Logical,
            Grammar::Trawl => Layout::Physical,
        };
        let options = Options {
            layout,
            include_dirs: Vec::new(),
            defines: Vec::new(),
            stdin: grammar == Grammar::Trawl,
        };
        parse(
            &cpp::preprocess_bytes(&fs, "/f", text.to_vec(), &options),
            grammar,
        )
    }

    fn pairs(parsed: &Parsed) -> Vec<(String, String)> {
        parsed
            .definitions
            .iter()
            .map(|d| {
                (
                    String::from_utf8_lossy(&d.name).into_owned(),
                    String::from_utf8_lossy(&d.value).into_owned(),
                )
            })
            .collect()
    }

    #[test]
    fn xrdb_keeps_patterns_and_odd_names() {
        let parsed = parse_text(
            b"! c\n  ! x: y\nwm*gaps.inner.size: 3\nwm. a .b:  v\nno colon\nwm.e:\n",
            Grammar::Xrdb,
        );
        assert_eq!(
            pairs(&parsed),
            [
                ("wm*gaps.inner.size".into(), "3".into()),
                ("wm. a .b".into(), "v".into()),
                ("wm.e".into(), String::new()),
            ]
        );
        assert_eq!(parsed.dropped.len(), 1);
        assert_eq!(parsed.dropped[0].line, 5);
    }

    #[test]
    fn trawl_drops_patterns_and_invalid_files() {
        let parsed = parse_text(
            "wm*x: 3\nwm.ok: v\u{a0}\n! c: d\nwm.a:b: c\nno colon\n".as_bytes(),
            Grammar::Trawl,
        );
        assert_eq!(
            pairs(&parsed),
            [("wm.ok".into(), "v".into()), ("wm.a".into(), "b: c".into())]
        );
        assert!(parse_text(b"wm.l: caf\xe9\n", Grammar::Trawl).invalid_utf8);
        assert_eq!(
            pairs(&parse_text(b"wm.l: caf\xe9\n", Grammar::Xrdb)).len(),
            1
        );
    }

    #[test]
    fn merging_keeps_what_was_replaced() {
        let def = |name: &str, value: &str, path: &str, line| Definition {
            name: name.into(),
            value: value.into(),
            path: path.into(),
            line,
        };
        let mut db = Database::default();
        db.merge(&[def("k", "1", "/u", 1)]);
        db.merge(&[def("k", "2", "/look", 4)]);
        db.merge(&[def("k", "1", "/u", 1)]);
        let entry = db.get(b"k").unwrap();
        assert_eq!(entry.definition.path, "/u");
        let overridden: Vec<&str> = entry.overridden().iter().map(|d| d.path.as_str()).collect();
        assert_eq!(overridden, ["/look"]);
    }

    #[test]
    fn a_rewritten_winner_hides_its_earlier_copies() {
        let def = |value: &str, path: &str, line| Definition {
            name: "wm.workspace.01.name".into(),
            value: value.into(),
            path: path.into(),
            line,
        };
        let mut db = Database::default();
        db.merge(&[def("\"1: a\"", "/u", 3)]);
        db.merge(&[def("1: look", "/look", 9)]);
        db.merge(&[def("\"1: a\"", "/u", 3)]);
        db.rewrite(|_, value| {
            Some(
                value
                    .iter()
                    .map(|&b| if b == b'"' { b'\'' } else { b })
                    .collect(),
            )
        });
        let entry = db.get(b"wm.workspace.01.name").unwrap();
        assert_eq!(entry.definition.value, b"'1: a'");
        let overridden: Vec<(&str, u32)> = entry
            .overridden()
            .iter()
            .map(|d| (d.path.as_str(), d.line))
            .collect();
        assert_eq!(overridden, [("/look", 9)]);
    }

    #[test]
    fn blanks_are_trimmed_on_both_sides() {
        assert_eq!(trim_blanks(b" \t wm.x \t"), b"wm.x");
        assert_eq!(trim_blanks(b"  "), b"");
    }

    #[test]
    fn each_overridden_definition_is_listed_once() {
        let def = |path: &str| Definition {
            name: "k".into(),
            value: path.into(),
            path: path.into(),
            line: 1,
        };
        let mut db = Database::default();
        for path in ["/a", "/b", "/c", "/b", "/d"] {
            db.merge(&[def(path)]);
        }
        let entry = db.get(b"k").unwrap();
        let overridden: Vec<&str> = entry.overridden().iter().map(|d| d.path.as_str()).collect();
        assert_eq!(overridden, ["/a", "/b", "/c"]);
    }
}
