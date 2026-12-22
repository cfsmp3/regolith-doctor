//! Reader for `os-release` files and files in the same syntax (such as
//! `/etc/regolith/version`).
//!
//! The syntax is the shell-compatible subset `os-release(5)` describes: one
//! `KEY=value` assignment per line, `#` comment lines and blank lines.
//! Values may be
//!
//! - double-quoted, where a backslash escapes `"`, `\`, `$` and backtick
//!   (before any other character it stays as written);
//! - single-quoted, taken exactly as written;
//! - unquoted, where a backslash escapes the character after it.
//!
//! Quoted and unquoted parts may follow each other (`A="x"'y'z` is `xyz`).
//! Whitespace around an unquoted value is dropped. Lines that are not valid
//! assignments (no `=`, a key that is not a shell variable name, an
//! unterminated quote or a trailing lone backslash) are skipped.

use std::collections::BTreeMap;

use crate::rootfs::{FsError, RootFs};

/// Where `os-release` lives, in lookup order (see `os-release(5)`).
pub const PATHS: [&str; 2] = ["/etc/os-release", "/usr/lib/os-release"];

/// A parsed `os-release` file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OsRelease {
    /// The path (inside the root) it was read from.
    pub path: &'static str,
    /// All fields.
    pub fields: BTreeMap<String, String>,
}

impl OsRelease {
    /// A field's value.
    pub fn get(&self, key: &str) -> Option<&str> {
        self.fields.get(key).map(String::as_str)
    }

    /// A field's value, treating an empty value as absent.
    pub fn non_empty(&self, key: &str) -> Option<&str> {
        self.get(key).filter(|v| !v.is_empty())
    }

    /// `ID`, lower-cased; `linux` when absent, as the spec says.
    pub fn id(&self) -> String {
        self.get("ID").unwrap_or("linux").to_ascii_lowercase()
    }

    /// The space-separated `ID_LIKE` list, lower-cased.
    pub fn id_like(&self) -> Vec<String> {
        self.get("ID_LIKE")
            .unwrap_or("")
            .split_whitespace()
            .map(str::to_ascii_lowercase)
            .collect()
    }

    /// `PRETTY_NAME`, else `NAME`, else `ID`.
    pub fn display_name(&self) -> String {
        self.get("PRETTY_NAME")
            .or_else(|| self.get("NAME"))
            .map(str::to_owned)
            .unwrap_or_else(|| self.id())
    }
}

/// Parses the text of an `os-release` file. A key assigned twice keeps its
/// last value.
pub fn parse(text: &str) -> BTreeMap<String, String> {
    let mut fields = BTreeMap::new();
    for line in text.lines() {
        if let Some((key, value)) = parse_line(line) {
            fields.insert(key.to_owned(), value);
        }
    }
    fields
}

/// Parses a single environment-style assignment, with the same syntax as
/// [`parse`]. Callers can keep the assignment's source line.
pub fn parse_line(line: &str) -> Option<(&str, String)> {
    let line = line.trim_start();
    if line.is_empty() || line.starts_with('#') {
        return None;
    }
    let (key, raw) = line.split_once('=')?;
    if !is_variable_name(key) {
        return None;
    }
    Some((key, unquote(raw)?))
}

fn is_variable_name(key: &str) -> bool {
    let mut chars = key.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Removes quoting and escapes from a value. `None` when a quote is not
/// closed or the value ends in a lone backslash.
fn unquote(raw: &str) -> Option<String> {
    let mut out = String::new();
    // Unquoted whitespace is held back until something follows it, so that
    // trailing whitespace is dropped and inner whitespace kept.
    let mut held = String::new();
    let mut chars = raw.trim_start().chars();
    while let Some(c) = chars.next() {
        if c.is_whitespace() {
            held.push(c);
            continue;
        }
        out.push_str(&held);
        held.clear();
        match c {
            '\'' => loop {
                match chars.next()? {
                    '\'' => break,
                    c => out.push(c),
                }
            },
            '"' => loop {
                match chars.next()? {
                    '"' => break,
                    '\\' => match chars.next()? {
                        c @ ('"' | '\\' | '$' | '`') => out.push(c),
                        c => {
                            out.push('\\');
                            out.push(c);
                        }
                    },
                    c => out.push(c),
                }
            },
            '\\' => out.push(chars.next()?),
            c => out.push(c),
        }
    }
    Some(out)
}

/// Reads the first `os-release` file found under the root. A path that is
/// absent or not a regular file falls through to the next one.
pub fn read(fs: &RootFs) -> Result<Option<OsRelease>, FsError> {
    for path in PATHS {
        if let Some(text) = fs.read_to_string(path)? {
            return Ok(Some(OsRelease {
                path,
                fields: parse(&text),
            }));
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempTree;

    #[test]
    fn parses_quoted_and_bare_values() {
        let fields = parse(
            "# comment\nNAME=\"Ubuntu\"\nID=ubuntu\nID_LIKE='debian'\n\nVERSION_CODENAME=noble\nbroken line\n",
        );
        assert_eq!(fields["NAME"], "Ubuntu");
        assert_eq!(fields["ID"], "ubuntu");
        assert_eq!(fields["ID_LIKE"], "debian");
        assert_eq!(fields["VERSION_CODENAME"], "noble");
        assert_eq!(fields.len(), 4);
    }

    #[test]
    fn id_defaults_to_linux_and_lowercases() {
        let osr = OsRelease {
            path: PATHS[0],
            fields: parse("ID_LIKE=\"Ubuntu Debian\"\n"),
        };
        assert_eq!(osr.id(), "linux");
        assert_eq!(osr.id_like(), vec!["ubuntu", "debian"]);
        assert_eq!(osr.display_name(), "linux");
    }

    #[test]
    fn double_quotes_escape_only_the_four_special_characters() {
        let fields = parse(concat!(r#"A="say \"hi\" \\ \$HOME \` \n""#, "\n",));
        assert_eq!(fields["A"], r#"say "hi" \ $HOME ` \n"#);
    }

    #[test]
    fn single_quotes_are_literal_and_unquoted_values_unescape() {
        let fields = parse("A='a\\\"b $c'\nB=x\\ y\\\\z\\q\nC=\"x\"'y'z\nD=  spaced value  \n");
        assert_eq!(fields["A"], "a\\\"b $c");
        assert_eq!(fields["B"], "x y\\zq");
        assert_eq!(fields["C"], "xyz");
        assert_eq!(fields["D"], "spaced value");
    }

    #[test]
    fn invalid_assignments_are_skipped() {
        let fields = parse(
            "1A=x\nA B=x\n-X=y\nU=\"open\nV='open\nW=trailing\\\n  # indented comment\nOK=1\n=v\n",
        );
        assert_eq!(fields.len(), 1, "{fields:?}");
        assert_eq!(fields["OK"], "1");
    }

    #[test]
    fn later_assignments_win() {
        assert_eq!(parse("A=1\nA=2\n")["A"], "2");
    }

    #[test]
    fn falls_back_to_usr_lib_when_etc_is_not_a_file() {
        let tree = TempTree::new();
        tree.dir("etc/os-release");
        tree.file("usr/lib/os-release", "ID=debian\n");
        let fs = RootFs::new(tree.path("")).unwrap();
        let osr = read(&fs).unwrap().unwrap();
        assert_eq!(osr.path, "/usr/lib/os-release");
        assert_eq!(osr.id(), "debian");
    }

    #[test]
    fn a_relative_link_keeps_the_etc_path() {
        let tree = TempTree::new();
        tree.file("usr/lib/os-release", "ID=ubuntu\n");
        tree.link("etc/os-release", "../usr/lib/os-release");
        let fs = RootFs::new(tree.path("")).unwrap();
        assert_eq!(read(&fs).unwrap().unwrap().path, "/etc/os-release");
    }
}
