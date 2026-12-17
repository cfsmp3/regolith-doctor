//! picom's configuration file, read the way picom 11 and 12 read it on
//! Debian and Ubuntu: libconfig 1.7's grammar with the options picom sets.
//!
//! - **Settings.** Only top-level settings are kept, by exact name; one
//!   inside a group is another setting. A name set again replaces the
//!   earlier setting (picom allows overrides), so the last one in reading
//!   order wins, with its file and line.
//! - **Values.** `true` and `false` in any letter case are booleans; a bare
//!   word that is neither is a syntax error. Adjacent strings join into
//!   one. `=` and `:` both assign, the `;` or `,` after a setting may be
//!   left out, comments are `#`, `//` and `/* … */`, and a carriage return
//!   is blank space.
//! - **`@include "file"`** at the start of a line reads that file in
//!   place. The file is searched as picom searches it: an absolute path as
//!   given when it exists, then relative to the directory of the real path
//!   of the configuration file (for nested includes too), then under
//!   `picom/include/` of the user configuration directory and of each
//!   system configuration directory. An include that cannot be found or
//!   read, nesting deeper than libconfig allows, and any syntax error make
//!   the whole file unreadable: picom then refuses to start.
//! - **Without `--config`** picom looks for `picom.conf`,
//!   `picom/picom.conf`, `compton.conf` and `compton/compton.conf` in the
//!   user configuration directory, then for `~/.compton.conf`, then for
//!   the four names in each system configuration directory ([`find`]).

use std::collections::BTreeMap;

use crate::rootfs::{FileKind, RootFs};

/// How deep `@include` may nest, as libconfig allows.
pub const MAX_INCLUDE_DEPTH: usize = 10;

/// The names picom looks for in a configuration directory, in order.
pub const CONFIG_NAMES: [&str; 4] = [
    "picom.conf",
    "picom/picom.conf",
    "compton.conf",
    "compton/compton.conf",
];

/// The file picom reads from the home when the user configuration
/// directory has none of [`CONFIG_NAMES`].
pub const LEGACY_NAME: &str = ".compton.conf";

/// What a setting holds, as far as lookups tell it apart.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    /// `true` or `false`.
    Bool(bool),
    /// An integer or a floating-point number.
    Number,
    /// A string, adjacent pieces joined.
    String(String),
    /// A group, `{ … }`.
    Group,
    /// An array, `[ … ]`.
    Array,
    /// A list, `( … )`.
    List,
}

/// A top-level setting and where it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Setting {
    /// Its value.
    pub value: Value,
    /// The file it is in, as a path inside the root: the configuration
    /// file as named, or the real path of an included file.
    pub path: String,
    /// The line of its name.
    pub line: u32,
}

/// The top-level settings of a configuration file, each the last one of
/// its name.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Config {
    settings: BTreeMap<String, Setting>,
}

impl Config {
    /// The setting of exactly this name, whatever it holds.
    pub fn setting(&self, name: &str) -> Option<&Setting> {
        self.settings.get(name)
    }

    /// The string a setting holds; `None` when it is absent or holds
    /// something else (picom's string lookup then fails).
    pub fn string(&self, name: &str) -> Option<&str> {
        match &self.setting(name)?.value {
            Value::String(s) => Some(s),
            _ => None,
        }
    }

    /// The boolean a setting holds; `None` when it is absent or holds
    /// something else (picom's boolean lookup then fails and the option
    /// keeps its default).
    pub fn boolean(&self, name: &str) -> Option<bool> {
        match self.setting(name)?.value {
            Value::Bool(b) => Some(b),
            _ => None,
        }
    }
}

/// Why a configuration file cannot be read.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ReadError {
    /// The file does not exist, is not a regular file, or cannot be read.
    #[error("{0} cannot be read")]
    Open(String),
    /// A syntax error.
    #[error("{path}:{line}: {message}")]
    Syntax {
        /// The file.
        path: String,
        /// The line.
        line: u32,
        /// What is wrong.
        message: String,
    },
    /// An include that cannot be found or read.
    #[error("{path}:{line}: cannot open include file {file}")]
    Include {
        /// The file holding the include.
        path: String,
        /// Its line.
        line: u32,
        /// The file named.
        file: String,
    },
}

/// The configuration directories picom searches, as it works them out
/// from its environment.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Dirs {
    /// `$XDG_CONFIG_HOME`, or `$HOME/.config` when it is unset; `None`
    /// without either.
    pub config_home: Option<String>,
    /// The absolute entries of `$XDG_CONFIG_DIRS`, or `/etc/xdg` when it is
    /// unset.
    pub config_dirs: Vec<String>,
}

impl Dirs {
    /// The directories for a home and the values of `XDG_CONFIG_HOME` and
    /// `XDG_CONFIG_DIRS` (`None`: unset). A set but empty value counts as
    /// set, as it does for picom.
    pub fn new(home: Option<&str>, config_home: Option<&str>, config_dirs: Option<&str>) -> Dirs {
        let config_home = match config_home {
            Some(value) => Some(value.to_owned()),
            None => home.map(|h| format!("{h}/.config")),
        };
        let config_dirs = config_dirs
            .unwrap_or("/etc/xdg")
            .split(':')
            .filter(|d| d.starts_with('/'))
            .map(str::to_owned)
            .collect();
        Dirs {
            config_home,
            config_dirs,
        }
    }
}

/// The file picom reads when no `--config` names one, or `None` when it
/// finds none and uses its defaults. A candidate counts when picom can
/// open it: a regular file the doctor can read, or a directory (which
/// opens, and then fails to read).
pub fn find(fs: &RootFs, home: Option<&str>, dirs: &Dirs) -> Option<String> {
    let mut candidates = Vec::new();
    if let Some(base) = &dirs.config_home {
        candidates.extend(CONFIG_NAMES.iter().map(|n| format!("{base}/{n}")));
    }
    if let Some(home) = home.filter(|h| !h.is_empty()) {
        candidates.push(format!("{home}/{LEGACY_NAME}"));
    }
    for base in &dirs.config_dirs {
        candidates.extend(CONFIG_NAMES.iter().map(|n| format!("{base}/{n}")));
    }
    candidates.into_iter().find(|path| opens(fs, path))
}

/// Whether picom's `fopen(path, "r")` succeeds.
fn opens(fs: &RootFs, path: &str) -> bool {
    match fs.kind(path) {
        Ok(FileKind::File) => matches!(fs.read(path), Ok(Some(_))),
        Ok(FileKind::Dir) => true,
        _ => false,
    }
}

/// Reads the configuration file `path` (absolute, inside the root).
pub fn read(fs: &RootFs, path: &str, dirs: &Dirs) -> Result<Config, ReadError> {
    let bytes = match fs.read(path) {
        Ok(Some(bytes)) => bytes,
        _ => return Err(ReadError::Open(path.to_owned())),
    };
    let include_dir = fs
        .canonical(path)
        .ok()
        .flatten()
        .and_then(|p| p.parent().map(|d| d.to_string_lossy().into_owned()));
    let mut lexer = Lexer {
        fs,
        dirs,
        include_dir,
        paths: Vec::new(),
        tokens: Vec::new(),
    };
    lexer.file(path.to_owned(), &bytes, 0)?;
    Parser {
        paths: &lexer.paths,
        tokens: &lexer.tokens,
        at: 0,
        settings: BTreeMap::new(),
    }
    .run()
}

/// A token of libconfig's scanner.
#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Name(String),
    Assign,
    Semicolon,
    Comma,
    Open(u8),
    Close(u8),
    Bool(bool),
    Integer,
    Float,
    Str(String),
}

/// A token and where it is.
#[derive(Debug, Clone)]
struct Token {
    tok: Tok,
    /// The file, as an index into the lexer's paths.
    file: usize,
    line: u32,
}

/// libconfig's scanner, with includes read in place.
struct Lexer<'a> {
    fs: &'a RootFs,
    dirs: &'a Dirs,
    /// The directory of the configuration file's real path.
    include_dir: Option<String>,
    paths: Vec<String>,
    tokens: Vec<Token>,
}

impl Lexer<'_> {
    fn file(&mut self, path: String, bytes: &[u8], depth: usize) -> Result<(), ReadError> {
        let file = self.paths.len();
        self.paths.push(path.clone());
        let syntax = |line: u32, message: &str| ReadError::Syntax {
            path: path.clone(),
            line,
            message: message.to_owned(),
        };
        let mut at = 0;
        let mut line = 1u32;
        // Only blanks since the start of the line: where `@include` counts.
        let mut line_start = true;
        while at < bytes.len() {
            let c = bytes[at];
            let next = bytes.get(at + 1).copied();
            match c {
                b'\n' => {
                    line += 1;
                    at += 1;
                    line_start = true;
                    continue;
                }
                b' ' | b'\t' => {
                    at += 1;
                    continue;
                }
                b'\r' => {
                    at += 1;
                    line_start = false;
                    continue;
                }
                b'#' => {
                    at = line_end(bytes, at);
                    line_start = false;
                    continue;
                }
                b'/' if next == Some(b'/') => {
                    at = line_end(bytes, at);
                    line_start = false;
                    continue;
                }
                b'/' if next == Some(b'*') => {
                    at += 2;
                    while at < bytes.len() && !bytes[at..].starts_with(b"*/") {
                        if bytes[at] == b'\n' {
                            line += 1;
                        }
                        at += 1;
                    }
                    at = (at + 2).min(bytes.len());
                    line_start = false;
                    continue;
                }
                b'@' => {
                    let Some(name_at) = include_open(bytes, at).filter(|_| line_start) else {
                        return Err(syntax(line, "syntax error"));
                    };
                    let include_line = line;
                    let (name, end, lines) = string(bytes, name_at)
                        .ok_or_else(|| syntax(include_line, "unterminated include"))?;
                    line += lines;
                    at = end;
                    line_start = false;
                    self.include(&path, include_line, &name, depth)?;
                    continue;
                }
                _ => {}
            }
            line_start = false;
            let (tok, end, lines) = match c {
                b'"' => {
                    let (s, end, lines) =
                        string(bytes, at + 1).ok_or_else(|| syntax(line, "unterminated string"))?;
                    (Tok::Str(s), end, lines)
                }
                b'=' | b':' => (Tok::Assign, at + 1, 0),
                b';' => (Tok::Semicolon, at + 1, 0),
                b',' => (Tok::Comma, at + 1, 0),
                b'{' | b'[' | b'(' => (Tok::Open(c), at + 1, 0),
                b'}' | b']' | b')' => (Tok::Close(c), at + 1, 0),
                c if c.is_ascii_alphabetic() || c == b'*' => {
                    let end = at
                        + bytes[at..]
                            .iter()
                            .take_while(|&&b| {
                                b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'*')
                            })
                            .count();
                    let word = String::from_utf8_lossy(&bytes[at..end]).into_owned();
                    let tok = if word.eq_ignore_ascii_case("true") {
                        Tok::Bool(true)
                    } else if word.eq_ignore_ascii_case("false") {
                        Tok::Bool(false)
                    } else {
                        Tok::Name(word)
                    };
                    (tok, end, 0)
                }
                c if c.is_ascii_digit() || matches!(c, b'+' | b'-' | b'.') => {
                    let (tok, end) =
                        number(bytes, at).ok_or_else(|| syntax(line, "syntax error"))?;
                    (tok, end, 0)
                }
                _ => return Err(syntax(line, "syntax error")),
            };
            self.tokens.push(Token { tok, file, line });
            line += lines;
            at = end;
        }
        Ok(())
    }

    /// Reads an included file in place.
    fn include(
        &mut self,
        from: &str,
        line: u32,
        name: &str,
        depth: usize,
    ) -> Result<(), ReadError> {
        let error = || ReadError::Include {
            path: from.to_owned(),
            line,
            file: name.to_owned(),
        };
        if depth + 1 >= MAX_INCLUDE_DEPTH {
            return Err(ReadError::Syntax {
                path: from.to_owned(),
                line,
                message: "include file nesting too deep".to_owned(),
            });
        }
        let path = self.locate(name).ok_or_else(error)?;
        let bytes = match self.fs.read(&path) {
            Ok(Some(bytes)) => bytes,
            _ => return Err(error()),
        };
        self.file(path, &bytes, depth + 1)
    }

    /// Where picom finds an included file, as its real path.
    fn locate(&self, name: &str) -> Option<String> {
        if name.is_empty() {
            return None;
        }
        let mut candidates = Vec::new();
        if name.starts_with('/') {
            candidates.push(name.to_owned());
        }
        if let Some(dir) = self.include_dir.as_deref().filter(|d| !d.is_empty()) {
            candidates.push(format!("{dir}/{name}"));
        }
        if let Some(home) = &self.dirs.config_home {
            candidates.push(format!("{home}/picom/include/{name}"));
        }
        for dir in &self.dirs.config_dirs {
            candidates.push(format!("{dir}/picom/include/{name}"));
        }
        candidates.into_iter().find_map(|path| {
            if !matches!(self.fs.exists(&path), Ok(true)) {
                return None;
            }
            self.fs
                .canonical(&path)
                .ok()
                .flatten()
                .map(|p| p.to_string_lossy().into_owned())
        })
    }
}

/// The index of the newline ending the line at `at`, or the end.
fn line_end(bytes: &[u8], at: usize) -> usize {
    bytes[at..]
        .iter()
        .position(|&b| b == b'\n')
        .map_or(bytes.len(), |p| at + p)
}

/// Where the file name of `@include` blanks `"` starts, when the text at
/// `at` is one.
fn include_open(bytes: &[u8], at: usize) -> Option<usize> {
    let rest = bytes[at..].strip_prefix(b"@include")?;
    let blanks = rest
        .iter()
        .take_while(|&&b| b == b' ' || b == b'\t')
        .count();
    (blanks > 0 && rest.get(blanks) == Some(&b'"')).then_some(at + 8 + blanks + 1)
}

/// The string starting after its opening quote at `at`: its value, the
/// index after the closing quote and the newlines inside. `None` when it
/// is not closed.
fn string(bytes: &[u8], mut at: usize) -> Option<(String, usize, u32)> {
    let mut out = Vec::new();
    let mut lines = 0;
    loop {
        let c = *bytes.get(at)?;
        at += 1;
        match c {
            b'"' => return Some((String::from_utf8_lossy(&out).into_owned(), at, lines)),
            b'\\' => {
                let e = *bytes.get(at)?;
                at += 1;
                match e {
                    b'n' => out.push(b'\n'),
                    b'r' => out.push(b'\r'),
                    b't' => out.push(b'\t'),
                    b'f' => out.push(0x0c),
                    b'x' => {
                        let hex = bytes.get(at..at + 2)?;
                        let value = std::str::from_utf8(hex)
                            .ok()
                            .and_then(|h| u8::from_str_radix(h, 16).ok())?;
                        out.push(value);
                        at += 2;
                    }
                    b'\n' => {
                        lines += 1;
                        out.push(b'\n');
                    }
                    other => out.push(other),
                }
            }
            b'\n' => {
                lines += 1;
                out.push(c);
            }
            _ => out.push(c),
        }
    }
}

/// A number at `at`: an integer (decimal, or hexadecimal without a sign,
/// with an optional `L` or `LL`) or a floating-point number, and the index
/// after it.
fn number(bytes: &[u8], at: usize) -> Option<(Tok, usize)> {
    let digits = |from: usize, hex: bool| {
        bytes[from..]
            .iter()
            .take_while(|b| {
                if hex {
                    b.is_ascii_hexdigit()
                } else {
                    b.is_ascii_digit()
                }
            })
            .count()
    };
    let long = |end: usize| {
        let ls = bytes[end..]
            .iter()
            .take(2)
            .take_while(|&&b| b == b'L')
            .count();
        end + ls
    };
    if bytes[at] == b'0' && matches!(bytes.get(at + 1), Some(b'x' | b'X')) {
        let n = digits(at + 2, true);
        if n > 0 {
            return Some((Tok::Integer, long(at + 2 + n)));
        }
    }
    let mut end = at;
    if matches!(bytes[end], b'+' | b'-') {
        end += 1;
    }
    let whole = digits(end, false);
    end += whole;
    let mut float = false;
    let mut fraction = 0;
    if bytes.get(end) == Some(&b'.') {
        float = true;
        end += 1;
        fraction = digits(end, false);
        end += fraction;
    }
    if whole == 0 && fraction == 0 && !float {
        return None;
    }
    if matches!(bytes.get(end), Some(b'e' | b'E')) {
        let mut exp = end + 1;
        if matches!(bytes.get(exp), Some(b'+' | b'-')) {
            exp += 1;
        }
        let n = digits(exp, false);
        if n > 0 {
            return Some((Tok::Float, exp + n));
        }
    }
    if float {
        Some((Tok::Float, end))
    } else {
        Some((Tok::Integer, long(end)))
    }
}

/// The class of an array element: libconfig refuses an array whose
/// elements differ.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Scalar {
    Bool,
    Integer,
    Float,
    String,
}

/// libconfig's grammar over the tokens of a file and its includes.
struct Parser<'a> {
    paths: &'a [String],
    tokens: &'a [Token],
    at: usize,
    settings: BTreeMap<String, Setting>,
}

impl Parser<'_> {
    fn run(mut self) -> Result<Config, ReadError> {
        while self.at < self.tokens.len() {
            self.setting(true)?;
        }
        Ok(Config {
            settings: self.settings,
        })
    }

    fn error(&self) -> ReadError {
        let token = self.tokens.get(self.at).or_else(|| self.tokens.last());
        match token {
            Some(t) => ReadError::Syntax {
                path: self.paths[t.file].clone(),
                line: t.line,
                message: "syntax error".to_owned(),
            },
            None => ReadError::Syntax {
                path: self.paths.first().cloned().unwrap_or_default(),
                line: 1,
                message: "syntax error".to_owned(),
            },
        }
    }

    fn peek(&self) -> Option<&Tok> {
        self.tokens.get(self.at).map(|t| &t.tok)
    }

    /// `name = value` with an optional `;` or `,`.
    fn setting(&mut self, top: bool) -> Result<(), ReadError> {
        let Some(Token {
            tok: Tok::Name(name),
            file,
            line,
        }) = self.tokens.get(self.at).cloned()
        else {
            return Err(self.error());
        };
        self.at += 1;
        if self.peek() != Some(&Tok::Assign) {
            return Err(self.error());
        }
        self.at += 1;
        let value = self.value()?;
        if matches!(self.peek(), Some(Tok::Semicolon | Tok::Comma)) {
            self.at += 1;
        }
        if top {
            self.settings.insert(
                name,
                Setting {
                    value,
                    path: self.paths[file].clone(),
                    line,
                },
            );
        }
        Ok(())
    }

    fn value(&mut self) -> Result<Value, ReadError> {
        let Some(tok) = self.peek().cloned() else {
            return Err(self.error());
        };
        self.at += 1;
        match tok {
            Tok::Bool(b) => Ok(Value::Bool(b)),
            Tok::Integer | Tok::Float => Ok(Value::Number),
            Tok::Str(first) => {
                let mut s = first;
                while let Some(Tok::Str(more)) = self.peek() {
                    s.push_str(more);
                    self.at += 1;
                }
                Ok(Value::String(s))
            }
            Tok::Open(b'{') => {
                while self.peek() != Some(&Tok::Close(b'}')) {
                    self.setting(false)?;
                }
                self.at += 1;
                Ok(Value::Group)
            }
            Tok::Open(b'[') => {
                let mut class = None;
                if self.peek() == Some(&Tok::Close(b']')) {
                    self.at += 1;
                    return Ok(Value::Array);
                }
                loop {
                    let scalar = match self.value()? {
                        Value::Bool(_) => Scalar::Bool,
                        Value::String(_) => Scalar::String,
                        Value::Number => match self.tokens[self.at - 1].tok {
                            Tok::Float => Scalar::Float,
                            _ => Scalar::Integer,
                        },
                        _ => {
                            self.at -= 1;
                            return Err(self.error());
                        }
                    };
                    if class.is_some_and(|c| c != scalar) {
                        self.at -= 1;
                        return Err(self.error());
                    }
                    class = Some(scalar);
                    match self.peek() {
                        Some(Tok::Comma) => self.at += 1,
                        Some(Tok::Close(b']')) => {
                            self.at += 1;
                            return Ok(Value::Array);
                        }
                        _ => return Err(self.error()),
                    }
                }
            }
            Tok::Open(b'(') => {
                if self.peek() == Some(&Tok::Close(b')')) {
                    self.at += 1;
                    return Ok(Value::List);
                }
                loop {
                    self.value()?;
                    match self.peek() {
                        Some(Tok::Comma) => self.at += 1,
                        Some(Tok::Close(b')')) => {
                            self.at += 1;
                            return Ok(Value::List);
                        }
                        _ => return Err(self.error()),
                    }
                }
            }
            _ => {
                self.at -= 1;
                Err(self.error())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempTree;

    fn dirs() -> Dirs {
        Dirs::new(Some("/home/user"), None, None)
    }

    fn parse(text: &str) -> Result<Config, ReadError> {
        let tree = TempTree::new();
        tree.file("/etc/p/config", text);
        read(&RootFs::new(tree.root()).unwrap(), "/etc/p/config", &dirs())
    }

    #[test]
    fn string_escapes_and_physical_newlines_keep_values_and_line_numbers() {
        let config = parse(r#"backend = "\n\r\t\f\x47\q";"#).unwrap();
        assert_eq!(config.string("backend"), Some("\n\r\t\u{c}Gq"));
        let config = parse("backend = \"G\nL\\\nX\";\nnext = true;").unwrap();
        assert_eq!(config.string("backend"), Some("G\nL\nX"));
        assert_eq!(config.setting("next").unwrap().line, 4);
        assert_eq!(config.string("next"), None);
    }

    #[test]
    fn numeric_and_aggregate_values_do_not_hide_the_next_setting() {
        let config = parse(concat!(
            "scale = [+.5, -2.0, 1e-9, 8e3]; bits = 0x10LL; ",
            "empty = []; list = (); backend = \"glx\";"
        ))
        .unwrap();
        assert_eq!(config.setting("scale").unwrap().value, Value::Array);
        assert_eq!(config.setting("bits").unwrap().value, Value::Number);
        assert_eq!(config.setting("empty").unwrap().value, Value::Array);
        assert_eq!(config.setting("list").unwrap().value, Value::List);
        assert_eq!(config.string("backend"), Some("glx"));
        for invalid in [
            "a =",
            "a = +;",
            "a = 0x;",
            "a = [1.0 2.0];",
            "a = [{ k = true; }];",
            "a = (1 2);",
        ] {
            assert!(parse(invalid).is_err(), "{invalid}");
        }
    }

    #[test]
    fn unusable_includes_report_the_including_file_and_line() {
        let tree = TempTree::new();
        tree.dir("/cfg/folder")
            .file("/cfg/main.conf", "\n@include \"folder\"\n");
        let fs = RootFs::new(tree.root()).unwrap();
        for name in ["folder", ""] {
            tree.file("/cfg/main.conf", format!("\n@include \"{name}\"\n"));
            assert_eq!(
                read(&fs, "/cfg/main.conf", &dirs()),
                Err(ReadError::Include {
                    path: "/cfg/main.conf".to_owned(),
                    line: 2,
                    file: name.to_owned(),
                })
            );
        }
        let error = parse("\n@include \"open").unwrap_err();
        assert!(matches!(error, ReadError::Syntax { line: 2, .. }));
    }

    #[test]
    fn a_directory_at_the_first_picom_candidate_stops_config_search() {
        let tree = TempTree::new();
        tree.dir("/home/user/.config/picom.conf")
            .file("/etc/xdg/picom.conf", "backend = \"glx\";");
        let fs = RootFs::new(tree.root()).unwrap();
        let dirs = Dirs::new(Some("/home/user"), None, None);
        let path = find(&fs, Some("/home/user"), &dirs).unwrap();
        assert_eq!(path, "/home/user/.config/picom.conf");
        assert_eq!(read(&fs, &path, &dirs), Err(ReadError::Open(path)));
    }

    fn backend(text: &str) -> Option<String> {
        parse(text).unwrap().string("backend").map(str::to_owned)
    }

    #[test]
    fn the_last_setting_of_a_name_wins_with_its_line() {
        let config = parse("backend = \"glx\";\nvsync = true;\nbackend = \"xrender\";\n").unwrap();
        assert_eq!(config.string("backend"), Some("xrender"));
        assert_eq!(config.setting("backend").unwrap().line, 3);
        assert_eq!(config.boolean("vsync"), Some(true));
    }

    #[test]
    fn only_exact_top_level_names_count() {
        let config = parse(
            "wintypes: { backend = \"glx\"; };\nxrender_sync_fence = true;\nBackend = \"glx\";\n",
        )
        .unwrap();
        assert_eq!(config.setting("backend"), None);
        assert_eq!(config.setting("xrender-sync-fence"), None);
        assert_eq!(config.string("Backend"), Some("glx"));
    }

    #[test]
    fn values_follow_libconfig() {
        assert_eq!(backend("backend : \"gl\" \"x\""), Some("glx".into()));
        assert_eq!(backend("backend = \"g\\x6cx\";"), Some("glx".into()));
        let config =
            parse("a = TRUE; b = fAlSe; c = 1; d = \"true\"; e = 0x1fL; f = -1.5e3;").unwrap();
        assert_eq!(config.boolean("a"), Some(true));
        assert_eq!(config.boolean("b"), Some(false));
        assert_eq!(config.boolean("c"), None);
        assert_eq!(config.boolean("d"), None);
        assert_eq!(config.setting("c").unwrap().value, Value::Number);
        assert_eq!(config.setting("f").unwrap().value, Value::Number);
        let config = parse("a = [1, 2]; b = (\"x\", { c = 1; }, [true]); g = {};").unwrap();
        assert_eq!(config.setting("a").unwrap().value, Value::Array);
        assert_eq!(config.setting("b").unwrap().value, Value::List);
        assert_eq!(config.setting("g").unwrap().value, Value::Group);
    }

    #[test]
    fn comments_line_ends_and_terminators() {
        let text = "# backend = \"x\";\r\n// backend = \"y\";\r\n/* backend =\r\n \"z\"; */ backend = \"glx\"\r\n";
        let config = parse(text).unwrap();
        assert_eq!(config.string("backend"), Some("glx"));
        assert_eq!(config.setting("backend").unwrap().line, 4);
        assert_eq!(backend("backend = \"glx\","), Some("glx".into()));
        assert_eq!(parse("").unwrap(), Config::default());
    }

    #[test]
    fn syntax_errors_fail_the_whole_file() {
        for text in [
            "vsync = yes;",
            "backend = glx;",
            "backend = \"glx\"; }",
            "backend \"glx\";",
            "a = [1, \"x\"];",
            "a = [1,];",
            "backend = \"glx",
            "a = 1; @include \"x\"",
            "a = %;",
        ] {
            assert!(
                matches!(parse(text), Err(ReadError::Syntax { .. })),
                "{text}"
            );
        }
    }

    #[test]
    fn includes_read_in_place_from_the_real_directory() {
        let tree = TempTree::new();
        tree.file(
            "/etc/real/config",
            "backend = \"xrender\";\n@include \"inc.conf\"\nvsync = false;\n",
        )
        .file(
            "/etc/real/inc.conf",
            "backend = \"glx\";\nvsync = true;\n@include \"sub/two.conf\"\n",
        )
        .file("/etc/real/sub/two.conf", "  @include \"three.conf\"\n")
        .file("/etc/real/three.conf", "fence = 1;\n")
        .file("/etc/real/sub/three.conf", "fence = 2;\n")
        .link("/etc/p/config", "../real/config");
        let fs = RootFs::new(tree.root()).unwrap();
        let config = read(&fs, "/etc/p/config", &dirs()).unwrap();
        let backend = config.setting("backend").unwrap();
        assert_eq!(config.string("backend"), Some("glx"));
        assert_eq!(
            (backend.path.as_str(), backend.line),
            ("/etc/real/inc.conf", 1)
        );
        assert_eq!(config.boolean("vsync"), Some(false));
        assert_eq!(config.setting("vsync").unwrap().path, "/etc/p/config");
        // A nested include resolves from the configuration's directory.
        assert_eq!(
            config.setting("fence").unwrap().path,
            "/etc/real/three.conf"
        );
    }

    #[test]
    fn include_search_and_failures() {
        let tree = TempTree::new();
        tree.file("/etc/p/config", "@include \"look.conf\"\n")
            .file(
                "/home/user/.config/picom/include/look.conf",
                "backend = \"glx\";\n",
            )
            .file("/etc/xdg/picom/include/look.conf", "backend = \"egl\";\n")
            .file(
                "/etc/p/abs",
                "@include \"/etc/xdg/picom/include/look.conf\"\n",
            )
            .file(
                "/etc/p/missing",
                "backend = \"glx\";\n@include \"nowhere.conf\"\n",
            )
            .file("/etc/p/loop", "@include \"loop\"\n");
        let fs = RootFs::new(tree.root()).unwrap();
        let config = read(&fs, "/etc/p/config", &dirs()).unwrap();
        assert_eq!(config.string("backend"), Some("glx"));
        let system = Dirs::new(Some("/home/user"), Some("/nowhere"), None);
        assert_eq!(
            read(&fs, "/etc/p/config", &system)
                .unwrap()
                .string("backend"),
            Some("egl")
        );
        assert_eq!(
            read(&fs, "/etc/p/abs", &dirs()).unwrap().string("backend"),
            Some("egl")
        );
        assert!(matches!(
            read(&fs, "/etc/p/missing", &dirs()),
            Err(ReadError::Include { line: 2, .. })
        ));
        assert!(matches!(
            read(&fs, "/etc/p/loop", &dirs()),
            Err(ReadError::Syntax { .. })
        ));
        assert!(matches!(
            read(&fs, "/etc/p/none", &dirs()),
            Err(ReadError::Open(_))
        ));
    }

    #[test]
    fn picom_finds_its_file_in_xdg_order() {
        let tree = TempTree::new();
        tree.file("/etc/xdg/compton.conf", "")
            .file("/etc/xdg/picom/picom.conf", "")
            .file("/home/user/.compton.conf", "");
        let fs = RootFs::new(tree.root()).unwrap();
        assert_eq!(
            find(&fs, Some("/home/user"), &dirs()).as_deref(),
            Some("/home/user/.compton.conf")
        );
        tree.file("/home/user/.config/compton/compton.conf", "");
        assert_eq!(
            find(&fs, Some("/home/user"), &dirs()).as_deref(),
            Some("/home/user/.config/compton/compton.conf")
        );
        let custom = Dirs::new(Some("/srv/x"), Some("/cfg"), Some("rel:/etc/xdg"));
        assert_eq!(custom.config_dirs, ["/etc/xdg"]);
        assert_eq!(
            find(&fs, Some("/srv/x"), &custom).as_deref(),
            Some("/etc/xdg/picom/picom.conf")
        );
        let none = Dirs::new(None, None, Some(""));
        assert_eq!(find(&fs, None, &none), None);
    }
}
