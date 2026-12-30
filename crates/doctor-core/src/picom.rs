//! Picom's libconfig grammar and build-specific file-reading behavior.
//!
//! - **Settings.** Top-level and group members have separate namespaces.
//!   Arrays and lists retain their entries. The last occurrence of a name
//!   wins unless the build uses libconfig 1.5, which refuses duplicates.
//! - **Values.** `true` and `false` in any letter case are booleans; a bare
//!   word that is neither is a syntax error. Adjacent strings join into
//!   one. `=` and `:` both assign, the `;` or `,` after a setting may be
//!   left out, comments are `#`, `//` and `/* … */`, and a carriage return
//!   is blank space.
//! - **Includes.** An include at the start of a line expands in place.
//!   A relative search starts beside the including file after resolving
//!   links. Builds that require a backend also search XDG picom include
//!   directories. Libconfig 1.5 refuses absolute includes. Read, depth
//!   and syntax failures invalidate the configuration.
//! - **Without `--config`** picom looks for `picom.conf`,
//!   `picom/picom.conf`, `compton.conf` and `compton/compton.conf` in the
//!   user configuration directory, then for `~/.compton.conf`, then for
//!   the four names in each system configuration directory ([`find`]).

use std::collections::BTreeMap;

use crate::rootfs::{FileKind, RootFs};

/// How deep `@include` may nest, as libconfig allows.
pub const MAX_INCLUDE_DEPTH: usize = 10;

const MAX_VALUE_DEPTH: usize = 128;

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
    /// An integer.
    Integer,
    /// A floating-point number.
    Float,
    /// A string, adjacent pieces joined.
    String(String),
    /// A group, `{ … }`.
    Group(Config),
    /// An array, `[ … ]`.
    Array(Vec<Setting>),
    /// A list, `( … )`.
    List(Vec<Setting>),
}

/// A setting or an element and where it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Setting {
    /// Its value.
    pub value: Value,
    /// The file it is in, as a path inside the root: the configuration
    /// file as named, or the real path of an included file.
    pub path: String,
    /// The line of its name.
    pub line: u32,
    /// Its position among the tokens, including expanded includes.
    pub order: usize,
}

/// The top-level settings of a configuration file, each the last one of
/// its name.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Config {
    settings: BTreeMap<String, Setting>,
    files: Vec<String>,
}

impl Config {
    /// The setting of exactly this name, whatever it holds.
    pub fn setting(&self, name: &str) -> Option<&Setting> {
        self.settings.get(name)
    }

    /// The winning names and values, in reading order.
    pub fn ordered(&self) -> Vec<(&str, &Setting)> {
        let mut settings: Vec<_> = self.settings.iter().map(|(k, v)| (k.as_str(), v)).collect();
        settings.sort_unstable_by_key(|(_, setting)| setting.order);
        settings
    }

    /// The files read, in order of first mention.
    pub fn files(&self) -> &[String] {
        &self.files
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
    /// An input that libconfig 1.5 refuses.
    #[error("{path}:{line}: {message}")]
    Libconfig15 {
        /// The file.
        path: String,
        /// The line.
        line: u32,
        /// The refusal.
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

/// Configuration-reading behavior of the installed picom.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReadProfile {
    /// Search the XDG picom include directories.
    pub xdg_includes: bool,
    /// Refuse repeated names and absolute includes.
    pub libconfig_15: bool,
}

/// Reads with the original doctor configuration defaults.
pub fn read(fs: &RootFs, path: &str, dirs: &Dirs) -> Result<Config, ReadError> {
    read_with_profile(
        fs,
        path,
        dirs,
        ReadProfile {
            xdg_includes: true,
            libconfig_15: false,
        },
    )
}

/// Reads the configuration file `path` (absolute, inside the root).
pub fn read_with_profile(
    fs: &RootFs,
    path: &str,
    dirs: &Dirs,
    profile: ReadProfile,
) -> Result<Config, ReadError> {
    if fs.kind(path).ok() != Some(FileKind::File) {
        return Err(ReadError::Open(path.to_owned()));
    }
    let bytes = match fs.read(path) {
        Ok(Some(bytes)) => bytes,
        _ => return Err(ReadError::Open(path.to_owned())),
    };
    let mut lexer = Lexer {
        fs,
        dirs,
        profile,
        paths: Vec::new(),
        tokens: Vec::new(),
    };
    lexer.file(path.to_owned(), &bytes, 0)?;
    Parser {
        paths: &lexer.paths,
        tokens: &lexer.tokens,
        at: 0,
        profile,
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
    profile: ReadProfile,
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
                    if at == bytes.len() {
                        return Err(syntax(line, "unterminated comment"));
                    }
                    at += 2;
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
        if depth >= MAX_INCLUDE_DEPTH {
            return Err(ReadError::Syntax {
                path: from.to_owned(),
                line,
                message: "include file nesting too deep".to_owned(),
            });
        }
        if self.profile.libconfig_15 && name.starts_with('/') {
            return Err(ReadError::Libconfig15 {
                path: from.to_owned(),
                line,
                message: "absolute include paths are unsupported by libconfig 1.5".to_owned(),
            });
        }
        let path = self.locate(from, name).ok_or_else(error)?;
        if self.fs.kind(&path).ok() != Some(FileKind::File) {
            return Err(error());
        }
        let bytes = match self.fs.read(&path) {
            Ok(Some(bytes)) => bytes,
            _ => return Err(error()),
        };
        self.file(path, &bytes, depth + 1)
    }

    /// Where picom finds an included file, as its real path.
    fn locate(&self, from: &str, name: &str) -> Option<String> {
        if name.is_empty() {
            return None;
        }
        let mut candidates = Vec::new();
        if name.starts_with('/') {
            candidates.push(name.to_owned());
        }
        if let Some(real) = self.fs.canonical(from).ok().flatten() {
            if let Some(dir) = real.parent() {
                candidates.push(format!("{}/{name}", dir.display()));
            }
        }
        if self.profile.xdg_includes {
            if let Some(home) = &self.dirs.config_home {
                candidates.push(format!("{home}/picom/include/{name}"));
            }
            for dir in &self.dirs.config_dirs {
                candidates.push(format!("{dir}/picom/include/{name}"));
            }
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
    profile: ReadProfile,
}

impl Parser<'_> {
    fn run(mut self) -> Result<Config, ReadError> {
        let mut config = self.group(None, 0)?;
        for path in self.paths {
            if !config.files.contains(path) {
                config.files.push(path.clone());
            }
        }
        Ok(config)
    }

    fn group(&mut self, closing: Option<u8>, depth: usize) -> Result<Config, ReadError> {
        let mut config = Config::default();
        loop {
            match (closing, self.peek()) {
                (None, None) => return Ok(config),
                (Some(end), Some(Tok::Close(actual))) if end == *actual => {
                    self.at += 1;
                    return Ok(config);
                }
                _ => {}
            }
            let (name, setting) = self.setting(depth)?;
            if self.profile.libconfig_15 && config.settings.contains_key(&name) {
                return Err(ReadError::Libconfig15 {
                    path: setting.path,
                    line: setting.line,
                    message: format!("duplicate setting name {name}"),
                });
            }
            config.settings.insert(name, setting);
        }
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
    fn setting(&mut self, depth: usize) -> Result<(String, Setting), ReadError> {
        let order = self.at;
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
        let value = self.value(depth)?;
        if matches!(self.peek(), Some(Tok::Semicolon | Tok::Comma)) {
            self.at += 1;
        }
        Ok((
            name,
            Setting {
                value,
                path: self.paths[file].clone(),
                line,
                order,
            },
        ))
    }

    fn element(&mut self, depth: usize) -> Result<Setting, ReadError> {
        let order = self.at;
        let token = self.tokens.get(order).ok_or_else(|| self.error())?;
        Ok(Setting {
            value: self.value(depth)?,
            path: self.paths[token.file].clone(),
            line: token.line,
            order,
        })
    }

    fn value(&mut self, depth: usize) -> Result<Value, ReadError> {
        if depth >= MAX_VALUE_DEPTH {
            return Err(self.error());
        }
        let Some(tok) = self.peek().cloned() else {
            return Err(self.error());
        };
        self.at += 1;
        match tok {
            Tok::Bool(b) => Ok(Value::Bool(b)),
            Tok::Integer => Ok(Value::Integer),
            Tok::Float => Ok(Value::Float),
            Tok::Str(first) => {
                let mut s = first;
                while let Some(Tok::Str(more)) = self.peek() {
                    s.push_str(more);
                    self.at += 1;
                }
                Ok(Value::String(s))
            }
            Tok::Open(b'{') => self.group(Some(b'}'), depth + 1).map(Value::Group),
            Tok::Open(b'[') => self.sequence(b']', depth + 1).map(Value::Array),
            Tok::Open(b'(') => self.sequence(b')', depth + 1).map(Value::List),
            _ => {
                self.at -= 1;
                Err(self.error())
            }
        }
    }
    fn sequence(&mut self, close: u8, depth: usize) -> Result<Vec<Setting>, ReadError> {
        let mut elements = Vec::new();
        if self.peek() == Some(&Tok::Close(close)) {
            self.at += 1;
            return Ok(elements);
        }
        let mut class = None;
        loop {
            let element = self.element(depth)?;
            if close == b']' {
                let scalar = match element.value {
                    Value::Bool(_) => Scalar::Bool,
                    Value::String(_) => Scalar::String,
                    Value::Integer => Scalar::Integer,
                    Value::Float => Scalar::Float,
                    _ => return Err(self.error()),
                };
                if class.is_some_and(|c| c != scalar) {
                    return Err(self.error());
                }
                class = Some(scalar);
            }
            elements.push(element);
            match self.peek() {
                Some(Tok::Comma) => self.at += 1,
                Some(Tok::Close(end)) if *end == close => {
                    self.at += 1;
                    return Ok(elements);
                }
                _ => return Err(self.error()),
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
        assert!(matches!(
            config.setting("scale").unwrap().value,
            Value::Array(_)
        ));
        assert_eq!(config.setting("bits").unwrap().value, Value::Integer);
        assert!(matches!(
            config.setting("empty").unwrap().value,
            Value::Array(_)
        ));
        assert!(matches!(
            config.setting("list").unwrap().value,
            Value::List(_)
        ));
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
        assert_eq!(config.setting("c").unwrap().value, Value::Integer);
        assert_eq!(config.setting("f").unwrap().value, Value::Float);
        let config = parse("a = [1, 2]; b = (\"x\", { c = 1; }, [true]); g = {};").unwrap();
        assert!(matches!(
            config.setting("a").unwrap().value,
            Value::Array(_)
        ));
        assert!(matches!(config.setting("b").unwrap().value, Value::List(_)));
        assert!(matches!(
            config.setting("g").unwrap().value,
            Value::Group(_)
        ));
    }

    #[test]
    fn comments_line_ends_and_terminators() {
        let text = "# backend = \"x\";\r\n// backend = \"y\";\r\n/* backend =\r\n \"z\"; */ backend = \"glx\"\r\n";
        let config = parse(text).unwrap();
        assert_eq!(config.string("backend"), Some("glx"));
        assert_eq!(config.setting("backend").unwrap().line, 4);
        assert_eq!(backend("backend = \"glx\","), Some("glx".into()));
        assert!(parse("").unwrap().ordered().is_empty());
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
        // A nested include resolves from its own real directory.
        assert_eq!(
            config.setting("fence").unwrap().path,
            "/etc/real/sub/three.conf"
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
    fn keeps_group_array_and_list_contents_at_their_source_lines() {
        let config = parse("blur: {\n method = \"box\";\n};\na = [\n \"x\"\n];\nrules = (\n { match = \"focused\"; }\n);").unwrap();
        let Value::Group(blur) = &config.setting("blur").unwrap().value else {
            panic!("blur group")
        };
        assert_eq!(blur.string("method"), Some("box"));
        assert_eq!(blur.setting("method").unwrap().line, 2);
        let Value::Array(array) = &config.setting("a").unwrap().value else {
            panic!("array")
        };
        assert_eq!(array[0].line, 5);
        let Value::List(rules) = &config.setting("rules").unwrap().value else {
            panic!("rules list")
        };
        let Value::Group(rule) = &rules[0].value else {
            panic!("rule group")
        };
        assert_eq!(rule.string("match"), Some("focused"));
        assert_eq!(rule.setting("match").unwrap().line, 8);
    }

    #[test]
    fn includes_keep_first_read_file_order_and_last_setting_order() {
        let tree = TempTree::new();
        tree.file(
            "/cfg/main",
            "z = 1;\na = 2;\n@include \"part\"\nz = 3;\n@include \"alias\"\n",
        )
        .file("/cfg/part", "m = 1.5;\n")
        .link("/cfg/alias", "part");
        let fs = RootFs::new(tree.root()).unwrap();
        let config = read(&fs, "/cfg/main", &dirs()).unwrap();
        assert_eq!(config.files(), ["/cfg/main", "/cfg/part"]);
        let ordered = config.ordered();
        assert_eq!(
            ordered.iter().map(|(name, _)| *name).collect::<Vec<_>>(),
            ["a", "z", "m"]
        );
        assert!(
            ordered
                .windows(2)
                .all(|pair| pair[0].1.order < pair[1].1.order)
        );
        assert_eq!(config.setting("z").unwrap().line, 4);
        assert_eq!(config.setting("m").unwrap().value, Value::Float);
    }

    #[test]
    fn reports_the_include_that_exceeds_the_depth_limit() {
        let tree = TempTree::new();
        for depth in 0..MAX_INCLUDE_DEPTH {
            tree.file(
                &format!("/cfg/{depth}"),
                format!("@include \"{}\"\n", depth + 1),
            );
        }
        let last = format!("/cfg/{MAX_INCLUDE_DEPTH}");
        tree.file(&last, "shadow = true;\n");
        let fs = RootFs::new(tree.root()).unwrap();
        let config = read(&fs, "/cfg/0", &dirs()).unwrap();
        assert_eq!(config.files().len(), MAX_INCLUDE_DEPTH + 1);
        assert_eq!(config.boolean("shadow"), Some(true));
        tree.file(&last, "@include \"too-deep\"\n")
            .file("/cfg/too-deep", "shadow = false;\n");
        assert_eq!(
            read(&fs, "/cfg/0", &dirs()),
            Err(ReadError::Syntax {
                path: last,
                line: 1,
                message: "include file nesting too deep".to_owned(),
            })
        );
    }

    #[test]
    fn bounds_nested_values_and_reports_unterminated_comments() {
        let within = format!(
            "a = {}1{};",
            "(".repeat(MAX_VALUE_DEPTH - 1),
            ")".repeat(MAX_VALUE_DEPTH - 1)
        );
        assert!(parse(&within).is_ok());
        let beyond = format!(
            "a = {}1{};",
            "(".repeat(MAX_VALUE_DEPTH),
            ")".repeat(MAX_VALUE_DEPTH)
        );
        assert!(matches!(
            parse(&beyond),
            Err(ReadError::Syntax { line: 1, .. })
        ));
        assert!(matches!(
            parse("backend = \"glx\";\n/* open\n"),
            Err(ReadError::Syntax { line: 3, message, .. }) if message == "unterminated comment"
        ));
    }

    #[test]
    fn old_libconfig_refuses_duplicates_and_absolute_includes() {
        let tree = TempTree::new();
        tree.file("/cfg/main", "shadow = true;\n@include \"part\"\n")
            .file("/cfg/part", "shadow = false;\n")
            .file("/cfg/absolute", "@include \"/cfg/part\"\n")
            .file("/cfg/xdg", "@include \"xdg.conf\"\n")
            .file("/home/user/.config/picom/include/xdg.conf", "vsync = true;");
        let fs = RootFs::new(tree.root()).unwrap();
        let old = ReadProfile {
            xdg_includes: false,
            libconfig_15: true,
        };
        assert!(matches!(read_with_profile(&fs, "/cfg/main", &dirs(), old),
            Err(ReadError::Libconfig15 {path, line: 1, ..}) if path == "/cfg/part"));
        assert!(matches!(
            read_with_profile(&fs, "/cfg/absolute", &dirs(), old),
            Err(ReadError::Libconfig15 { line: 1, .. })
        ));
        assert!(matches!(
            read_with_profile(&fs, "/cfg/xdg", &dirs(), old),
            Err(ReadError::Include { line: 1, .. })
        ));
        assert_eq!(
            read(&fs, "/cfg/main", &dirs()).unwrap().boolean("shadow"),
            Some(false)
        );
        assert_eq!(
            read(&fs, "/cfg/xdg", &dirs()).unwrap().boolean("vsync"),
            Some(true)
        );
    }

    #[test]
    fn a_file_beyond_the_read_limit_reports_its_calling_location() {
        let tree = TempTree::new();
        tree.file("/cfg/main", "shadow = true;\n@include \"large.conf\"\n");
        std::fs::File::create(tree.path("/cfg/large.conf"))
            .unwrap()
            .set_len(crate::rootfs::MAX_FILE_SIZE + 1)
            .unwrap();
        let fs = RootFs::new(tree.root()).unwrap();
        let system_dirs = Dirs::new(None, None, None);
        assert_eq!(
            read(&fs, "/cfg/large.conf", &system_dirs),
            Err(ReadError::Open("/cfg/large.conf".to_owned()))
        );
        assert_eq!(
            read(&fs, "/cfg/main", &system_dirs),
            Err(ReadError::Include {
                path: "/cfg/main".to_owned(),
                line: 2,
                file: "large.conf".to_owned(),
            })
        );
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
