//! Reader for apt configuration (`apt.conf(5)`).
//!
//! Files are `/etc/apt/apt.conf` followed by the files of
//! `/etc/apt/apt.conf.d` in lexical order, keeping only names made of
//! letters, digits, `_`, `-` and `.` that have no extension or the `.conf`
//! extension, as apt does.
//!
//! The syntax covered is `A::B "value";` assignments (values may also be
//! bare words), nested scopes `A { B { C "value"; }; };` whose names may be
//! quoted and contain dots, and `//`, `/* */` and `#` comments. `#include`
//! and `#clear` are not supported; they are read as comments. List items
//! (a value with no name) are ignored, and so are scopes nested deeper than
//! [`MAX_DEPTH`].

use std::collections::BTreeMap;
use std::ops::Range;

use crate::rootfs::{FsError, RootFs};
use crate::sources::is_valid_file_name;

/// The main configuration file.
pub const APT_CONF: &str = "/etc/apt/apt.conf";
/// The configuration fragment directory.
pub const APT_CONF_DIR: &str = "/etc/apt/apt.conf.d";

/// One `name value;` assignment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Assignment {
    /// The full name split at `::`, as written (apt compares names without
    /// regard to case).
    pub key: Vec<String>,
    /// The value.
    pub value: String,
    /// The file, as a path inside the root.
    pub path: String,
    /// 1-based line of the name.
    pub line: u32,
    /// The statement's bytes in the file: from the first byte of its name
    /// (inside any scopes around it) through the `;` that ends it.
    pub span: Range<usize>,
}

impl Assignment {
    /// The name in the form apt compares: lower-cased parts joined by `::`.
    pub fn normalized_key(&self) -> String {
        normalize(&self.key)
    }
}

/// Lower-cases name parts and joins them with `::`.
pub fn normalize<S: AsRef<str>>(parts: &[S]) -> String {
    parts
        .iter()
        .map(|p| p.as_ref().to_ascii_lowercase())
        .collect::<Vec<_>>()
        .join("::")
}

/// Every assignment, in the order apt reads them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AptConfig {
    /// The assignments in reading order.
    pub assignments: Vec<Assignment>,
}

impl AptConfig {
    /// The effective assignment of every name: the last one read.
    pub fn effective(&self) -> BTreeMap<String, &Assignment> {
        let mut map = BTreeMap::new();
        for assignment in &self.assignments {
            map.insert(assignment.normalized_key(), assignment);
        }
        map
    }

    /// The effective assignment of one name, given as `::`-separated parts.
    pub fn get(&self, key: &[&str]) -> Option<&Assignment> {
        let wanted = normalize(key);
        self.assignments
            .iter()
            .rev()
            .find(|a| a.normalized_key() == wanted)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Token {
    Word(String),
    Quoted(String),
    Open,
    Close,
    Semi,
}

/// A token with the 1-based line it starts on and its byte range.
struct Lexeme {
    token: Token,
    line: u32,
    span: Range<usize>,
}

/// The characters of a file with their byte offsets. A byte sequence that
/// is not valid UTF-8 reads as one U+FFFD, as with
/// [`String::from_utf8_lossy`], so text read this way matches the lossy
/// text while every offset still points into the original bytes.
#[derive(Clone)]
struct Chars<'a> {
    chunks: std::str::Utf8Chunks<'a>,
    /// The valid characters of the current chunk.
    valid: std::str::CharIndices<'a>,
    /// Offset of the current chunk.
    base: usize,
    /// Offset of the current chunk's invalid sequence, still to be read.
    invalid: Option<usize>,
    /// Offset of the next chunk.
    next_base: usize,
}

impl<'a> Chars<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Chars {
            chunks: bytes.utf8_chunks(),
            valid: "".char_indices(),
            base: 0,
            invalid: None,
            next_base: 0,
        }
    }
}

impl Iterator for Chars<'_> {
    type Item = (usize, char);

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if let Some((i, c)) = self.valid.next() {
                return Some((self.base + i, c));
            }
            if let Some(at) = self.invalid.take() {
                return Some((at, char::REPLACEMENT_CHARACTER));
            }
            let chunk = self.chunks.next()?;
            self.base = self.next_base;
            self.valid = chunk.valid().char_indices();
            let invalid_at = self.base + chunk.valid().len();
            self.invalid = (!chunk.invalid().is_empty()).then_some(invalid_at);
            self.next_base = invalid_at + chunk.invalid().len();
        }
    }
}

/// Splits configuration text into tokens. Comments and whitespace are
/// skipped.
struct Lexer<'a> {
    chars: std::iter::Peekable<Chars<'a>>,
    len: usize,
    line: u32,
}

impl<'a> Lexer<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Lexer {
            chars: Chars::new(bytes).peekable(),
            len: bytes.len(),
            line: 1,
        }
    }

    /// Offset of the next character, or the end of the text.
    fn offset(&mut self) -> usize {
        self.chars.peek().map_or(self.len, |&(at, _)| at)
    }

    /// The next character, without consuming it.
    fn peek(&mut self) -> Option<char> {
        self.chars.peek().map(|&(_, c)| c)
    }

    /// Consumes one character, counting lines.
    fn bump(&mut self) -> Option<char> {
        let (_, c) = self.chars.next()?;
        if c == '\n' {
            self.line += 1;
        }
        Some(c)
    }

    /// Whether the text ahead starts a `//` or `/*` comment.
    fn at_comment(&self) -> bool {
        let mut ahead = self.chars.clone().map(|(_, c)| c);
        ahead.next() == Some('/') && matches!(ahead.next(), Some('/' | '*'))
    }

    fn skip_line(&mut self) {
        while self.chars.next_if(|&(_, c)| c != '\n').is_some() {}
    }

    fn skip_block_comment(&mut self) {
        let mut previous = None;
        while let Some(c) = self.bump() {
            if previous == Some('*') && c == '/' {
                return;
            }
            previous = Some(c);
        }
    }

    /// Skips whitespace and comments.
    fn skip_trivia(&mut self) {
        loop {
            match self.peek() {
                Some(c) if c.is_whitespace() => {
                    self.bump();
                }
                Some('#') => self.skip_line(),
                Some('/') if self.at_comment() => {
                    self.bump();
                    if self.bump() == Some('/') {
                        self.skip_line();
                    } else {
                        self.skip_block_comment();
                    }
                }
                _ => return,
            }
        }
    }
}

impl Iterator for Lexer<'_> {
    type Item = Lexeme;

    fn next(&mut self) -> Option<Self::Item> {
        self.skip_trivia();
        let line = self.line;
        let start = self.offset();
        let token = match self.bump()? {
            '{' => Token::Open,
            '}' => Token::Close,
            ';' => Token::Semi,
            '"' => {
                let mut value = String::new();
                while let Some(c) = self.bump().filter(|&c| c != '"') {
                    value.push(c);
                }
                Token::Quoted(value)
            }
            first => {
                let mut word = String::from(first);
                while let Some(c) = self.peek() {
                    if c.is_whitespace() || matches!(c, '{' | '}' | ';' | '"') || self.at_comment()
                    {
                        break;
                    }
                    word.push(c);
                    self.bump();
                }
                Token::Word(word)
            }
        };
        let end = self.offset();
        Some(Lexeme {
            token,
            line,
            span: start..end,
        })
    }
}

fn split_name(name: &str) -> Vec<String> {
    name.split("::")
        .filter(|p| !p.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Scopes nested deeper than this are skipped with everything inside them.
/// Real configuration nests a few levels; the limit keeps a hostile file
/// from costing memory in proportion to the square of its size.
pub const MAX_DEPTH: usize = 64;

/// Parses one configuration file.
pub fn parse(path: &str, text: &str) -> Vec<Assignment> {
    parse_bytes(path, text.as_bytes())
}

/// Parses one configuration file given as bytes. Bytes that are not valid
/// UTF-8 read as U+FFFD in names and values; spans are offsets into
/// `bytes`.
pub fn parse_bytes(path: &str, bytes: &[u8]) -> Vec<Assignment> {
    let mut assignments = Vec::new();
    // Name parts of the open scopes, outermost first.
    let mut scope: Vec<String> = Vec::new();
    // Length of `scope` before each open scope was entered.
    let mut starts: Vec<usize> = Vec::new();
    // Scopes open beyond `MAX_DEPTH`, whose contents are skipped.
    let mut too_deep = 0usize;
    // Words and strings of the statement being read, with their line and
    // first byte.
    let mut pending: Vec<(String, u32, usize)> = Vec::new();
    for Lexeme { token, line, span } in Lexer::new(bytes) {
        match token {
            Token::Word(text) | Token::Quoted(text) => pending.push((text, line, span.start)),
            Token::Open => {
                if too_deep > 0 || starts.len() == MAX_DEPTH {
                    too_deep += 1;
                } else {
                    starts.push(scope.len());
                    if let Some((name, ..)) = pending.first() {
                        scope.extend(split_name(name));
                    }
                }
                pending.clear();
            }
            Token::Close => {
                if too_deep > 0 {
                    too_deep -= 1;
                } else if let Some(start) = starts.pop() {
                    scope.truncate(start);
                }
                pending.clear();
            }
            Token::Semi if too_deep > 0 => pending.clear(),
            Token::Semi => {
                let mut words = pending.drain(..);
                // `name value;` assigns; a lone value is a list item.
                if let (Some((name, line, start)), Some((value, ..))) = (words.next(), words.next())
                {
                    let mut key = scope.clone();
                    key.extend(split_name(&name));
                    if !key.is_empty() {
                        assignments.push(Assignment {
                            key,
                            value,
                            path: path.to_owned(),
                            line,
                            span: start..span.end,
                        });
                    }
                }
            }
        }
    }
    assignments
}

/// Whether apt reads a file of `apt.conf.d` with this name.
pub fn is_config_fragment(name: &str) -> bool {
    is_valid_file_name(name)
        && match name.rsplit_once('.') {
            None => true,
            Some((_, ext)) => ext == "conf",
        }
}

/// The files apt reads its configuration from, in reading order:
/// [`APT_CONF`], then the fragments of [`APT_CONF_DIR`] apt accepts.
pub fn files(fs: &RootFs) -> Result<Vec<String>, FsError> {
    let mut paths = vec![APT_CONF.to_owned()];
    paths.extend(
        fs.read_dir(APT_CONF_DIR)?
            .into_iter()
            .filter(|name| is_config_fragment(name))
            .map(|name| format!("{APT_CONF_DIR}/{name}")),
    );
    Ok(paths)
}

/// Reads the whole configuration.
pub fn read(fs: &RootFs) -> Result<AptConfig, FsError> {
    let mut config = AptConfig::default();
    for path in files(fs)? {
        if let Some(bytes) = fs.read(&path)? {
            config.assignments.extend(parse_bytes(&path, &bytes));
        }
    }
    Ok(config)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempTree;

    #[test]
    fn scopes_beyond_the_depth_limit_are_skipped() {
        let deep = 100_000;
        let mut text = "a {".repeat(deep);
        text.push_str("X \"1\";");
        text.push_str(&"};".repeat(deep));
        text.push_str("\nAcquire::AllowInsecureRepositories \"true\";\n");
        let a = parse("/etc/apt/apt.conf.d/deep", &text);
        assert_eq!(a.len(), 1, "only the assignment after the deep scopes");
        assert_eq!(a[0].normalized_key(), "acquire::allowinsecurerepositories");
        assert_eq!(a[0].line, 2);
        let mut at_limit = "a {".repeat(MAX_DEPTH);
        at_limit.push_str("X \"1\";");
        at_limit.push_str(&"};".repeat(MAX_DEPTH));
        let a = parse("/x", &at_limit);
        assert_eq!(a[0].key.len(), MAX_DEPTH + 1);
    }

    #[test]
    fn a_scope_without_a_name_a_stray_close_and_an_empty_name() {
        // A scope that opens with no name adds nothing to the names inside
        // it; a close with nothing open is passed over; a name of only
        // `::` names nothing and assigns nothing.
        let text = "{ A::B \"1\"; };\n};\n\"::\" \"2\";\nC \"3\";\n";
        let summary: Vec<(String, String)> = parse("/p", text)
            .into_iter()
            .map(|a| (a.key.join("::"), a.value))
            .collect();
        assert_eq!(
            summary,
            [("A::B".into(), "1".into()), ("C".into(), "3".into())]
        );
    }

    #[test]
    fn flat_and_nested_assignments_with_comments() {
        let text = r#"
// comment "x";
Acquire::https::Verify-Peer "false"; # trailing
/* block
   Acquire::https::Verify-Host "false";
*/
Acquire {
  https {
    "archive.regolith-desktop.com" {
      Verify-Host "false";
    };
  };
  AllowInsecureRepositories true;
};
APT::Never-MarkAuto-Sections { "metapackages"; "x"; };
"#;
        let a = parse("/etc/apt/apt.conf", text);
        let summary: Vec<(String, &str, u32)> = a
            .iter()
            .map(|a| (a.key.join("::"), a.value.as_str(), a.line))
            .collect();
        assert_eq!(
            summary,
            [
                ("Acquire::https::Verify-Peer".into(), "false", 3),
                (
                    "Acquire::https::archive.regolith-desktop.com::Verify-Host".into(),
                    "false",
                    10
                ),
                ("Acquire::AllowInsecureRepositories".into(), "true", 13),
            ]
        );
    }

    #[test]
    fn comments_end_words_and_block_comments_count_lines() {
        let text = "A::B \"1\";/* one\ntwo */ C::D bare//tail\n;\n# E::F \"x\";\nG::H \"multi\nline\"; I::J v;";
        let summary: Vec<(String, String, u32)> = parse("/p", text)
            .into_iter()
            .map(|a| (a.key.join("::"), a.value, a.line))
            .collect();
        assert_eq!(
            summary,
            [
                ("A::B".into(), "1".into(), 1),
                ("C::D".into(), "bare".into(), 2),
                ("G::H".into(), "multi\nline".into(), 5),
                ("I::J".into(), "v".into(), 6),
            ]
        );
    }

    #[test]
    fn later_assignments_override_and_names_ignore_case() {
        let mut config = AptConfig::default();
        config
            .assignments
            .extend(parse("/a", "acquire::HTTPS::verify-peer \"false\";\n"));
        config
            .assignments
            .extend(parse("/b", "\n\nAcquire::https::Verify-Peer \"true\";\n"));
        let effective = config.get(&["Acquire", "https", "Verify-Peer"]).unwrap();
        assert_eq!((effective.path.as_str(), effective.line), ("/b", 3));
        assert_eq!(config.effective().len(), 1);
    }

    #[test]
    fn fragment_names_follow_apt_rules() {
        for good in ["99verify", "50regolith.conf", "a.b.conf", "x_y-z"] {
            assert!(is_config_fragment(good), "{good}");
        }
        for bad in ["99verify.bak", "a.conf~", "with space", "x.dpkg-old", ""] {
            assert!(!is_config_fragment(bad), "{bad}");
        }
    }

    #[test]
    fn reads_apt_conf_then_fragments_in_order() {
        let tree = TempTree::new();
        tree.file("etc/apt/apt.conf", "A::B \"1\";\n");
        tree.file("etc/apt/apt.conf.d/20b", "A::B \"3\";\n");
        tree.file("etc/apt/apt.conf.d/10a.conf", "A::B \"2\";\n");
        tree.file("etc/apt/apt.conf.d/30c.disabled", "A::B \"4\";\n");
        let fs = RootFs::new(tree.path("")).unwrap();
        let config = read(&fs).unwrap();
        let values: Vec<&str> = config
            .assignments
            .iter()
            .map(|a| a.value.as_str())
            .collect();
        assert_eq!(values, ["1", "2", "3"]);
        assert_eq!(
            config.get(&["a", "b"]).unwrap().path,
            "/etc/apt/apt.conf.d/20b"
        );
    }
}
