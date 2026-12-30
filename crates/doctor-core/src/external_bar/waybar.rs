//! Waybar's command line, configuration and style search, and its JSON
//! reader with comments and trailing commas.

use super::{exists, expand_home};
use crate::{FsError, RootFs};

/// Where a file a start needs comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Located {
    /// The file Waybar loads.
    Found(String),
    /// The path given, which does not exist.
    Missing(String),
    /// No directory of the search list holds it; the paths searched.
    NotFound(Vec<String>),
    /// A relative path: not judged.
    Unknown,
}

/// The `-c` and `-s` paths of a start.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Arguments {
    /// The configuration.
    pub config: Option<String>,
    /// The style sheet.
    pub style: Option<String>,
    /// The requested bar id.
    pub bar: Option<String>,
}

/// Reads Waybar's options: `-c`, `-s`, `-l` and `-b` take a value, in the
/// space or the `=` form.
pub fn arguments(args: &[String]) -> Arguments {
    let mut out = Arguments::default();
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        let (name, inline) = match arg.split_once('=') {
            Some((name, value)) if name.starts_with('-') => (name, Some(value.to_owned())),
            _ => (arg.as_str(), None),
        };
        let slot = match name {
            "-c" | "--config" => &mut out.config,
            "-s" | "--style" => &mut out.style,
            "-b" | "--bar" => &mut out.bar,
            "-l" | "--log-level" => {
                if inline.is_none() {
                    iter.next();
                }
                continue;
            }
            _ => continue,
        };
        *slot = inline.or_else(|| iter.next().cloned());
    }
    out
}

/// The search directories.
pub fn search_dirs(config_home: Option<&str>, home: Option<&str>) -> Vec<String> {
    let mut out = Vec::new();
    let home = home.map(|h| h.trim_end_matches('/'));
    if let Some(dir) = config_home {
        out.push(format!("{}/waybar", dir.trim_end_matches('/')));
    }
    if let Some(home) = home {
        let default = format!("{home}/.config/waybar");
        if !out.contains(&default) {
            out.push(default);
        }
        out.push(format!("{home}/waybar"));
    }
    out.push("/etc/xdg/waybar".to_owned());
    out
}

fn locate_one(
    fs: &RootFs,
    given: Option<&str>,
    names: &[&str],
    config_home: Option<&str>,
    home: Option<&str>,
) -> Result<Located, FsError> {
    if let Some(path) = given {
        let path = expand_home(home, path);
        if !path.starts_with('/') {
            return Ok(Located::Unknown);
        }
        return Ok(if exists(fs, &path)? {
            Located::Found(path)
        } else {
            Located::Missing(path)
        });
    }
    let mut searched = Vec::new();
    for dir in search_dirs(config_home, home) {
        for name in names {
            let path = format!("{dir}/{name}");
            if exists(fs, &path)? {
                return Ok(Located::Found(path));
            }
            searched.push(path);
        }
    }
    Ok(Located::NotFound(searched))
}

/// Finds the configuration a start reads.
pub fn locate_config(
    fs: &RootFs,
    args: &Arguments,
    config_home: Option<&str>,
    home: Option<&str>,
) -> Result<Located, FsError> {
    locate_one(
        fs,
        args.config.as_deref(),
        &["config", "config.jsonc"],
        config_home,
        home,
    )
}

/// Finds the style sheet a start reads.
pub fn locate_style(
    fs: &RootFs,
    args: &Arguments,
    config_home: Option<&str>,
    home: Option<&str>,
) -> Result<Located, FsError> {
    locate_one(fs, args.style.as_deref(), &["style.css"], config_home, home)
}

/// A JSON value, with the line of each string.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    /// An object, keys in order (repeated keys kept; the later wins).
    Object(Vec<(String, Value)>),
    /// An array.
    Array(Vec<Value>),
    /// A string and its line.
    String(String, u32),
    /// A number, boolean or null.
    Scalar,
}

impl Value {
    /// The value of a key; the later of repeated keys wins.
    pub fn get(&self, key: &str) -> Option<&Value> {
        match self {
            Value::Object(entries) => entries.iter().rev().find(|(k, _)| k == key).map(|e| &e.1),
            _ => None,
        }
    }

    /// The bar objects: the root object, or each object of a root array.
    pub fn bars(&self) -> Vec<&Value> {
        match self {
            Value::Object(_) => vec![self],
            Value::Array(items) => items
                .iter()
                .filter(|v| matches!(v, Value::Object(_)))
                .collect(),
            _ => Vec::new(),
        }
    }

    /// The module entries of a bar object, with their lines.
    pub fn modules(&self) -> Vec<(String, u32)> {
        let mut out = Vec::new();
        for list in ["modules-left", "modules-center", "modules-right"] {
            if let Some(Value::Array(items)) = self.get(list) {
                for item in items {
                    if let Value::String(name, line) = item {
                        out.push((name.clone(), *line));
                    }
                }
            }
        }
        out
    }
}

/// Reads a configuration as Waybar does; `None` on a parse error.
pub fn parse(text: &str) -> Option<Value> {
    let mut reader = Reader {
        bytes: text.as_bytes(),
        at: 0,
        line: 1,
    };
    reader.value(0)
}

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
    line: u32,
}

impl Reader<'_> {
    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.at).copied()
    }

    fn bump(&mut self) -> Option<u8> {
        let c = self.peek()?;
        self.at += 1;
        if c == b'\n' {
            self.line += 1;
        }
        Some(c)
    }

    fn blank(&mut self) -> Option<()> {
        loop {
            match self.peek() {
                Some(b' ' | b'\t' | b'\r' | b'\n') => {
                    self.bump();
                }
                Some(b'/') => match self.bytes.get(self.at + 1) {
                    Some(b'/') => {
                        while self.peek().is_some_and(|c| c != b'\n') {
                            self.bump();
                        }
                    }
                    Some(b'*') => {
                        self.bump();
                        self.bump();
                        loop {
                            match self.bump()? {
                                b'*' if self.peek() == Some(b'/') => {
                                    self.bump();
                                    break;
                                }
                                _ => {}
                            }
                        }
                    }
                    _ => return None,
                },
                _ => return Some(()),
            }
        }
    }

    fn value(&mut self, depth: usize) -> Option<Value> {
        // Bound recursion on configuration supplied by the inspected root.
        if depth == 256 {
            return None;
        }
        self.blank()?;
        match self.peek()? {
            b'{' => {
                self.bump();
                let mut entries = Vec::new();
                loop {
                    self.blank()?;
                    if self.peek()? == b'}' {
                        self.bump();
                        return Some(Value::Object(entries));
                    }
                    let Value::String(key, _) = self.string()? else {
                        return None;
                    };
                    self.blank()?;
                    if self.bump()? != b':' {
                        return None;
                    }
                    let value = self.value(depth + 1)?;
                    entries.push((key, value));
                    self.blank()?;
                    match self.bump()? {
                        b',' => {}
                        b'}' => return Some(Value::Object(entries)),
                        _ => return None,
                    }
                }
            }
            b'[' => {
                self.bump();
                let mut items = Vec::new();
                loop {
                    self.blank()?;
                    if self.peek()? == b']' {
                        self.bump();
                        return Some(Value::Array(items));
                    }
                    items.push(self.value(depth + 1)?);
                    self.blank()?;
                    match self.bump()? {
                        b',' => {}
                        b']' => return Some(Value::Array(items)),
                        _ => return None,
                    }
                }
            }
            b'"' => self.string(),
            b't' => self.word(b"true"),
            b'f' => self.word(b"false"),
            b'n' => self.word(b"null"),
            b'-' | b'0'..=b'9' => self.number(),
            _ => None,
        }
    }

    fn string(&mut self) -> Option<Value> {
        self.blank()?;
        let start = self.at;
        if self.bump()? != b'"' {
            return None;
        }
        let line = self.line;
        loop {
            match self.bump()? {
                b'"' => {
                    let text = serde_json::from_slice(&self.bytes[start..self.at]).ok()?;
                    return Some(Value::String(text, line));
                }
                b'\\' => {
                    self.bump()?;
                }
                _ => {}
            }
        }
    }

    fn word(&mut self, word: &[u8]) -> Option<Value> {
        if self.bytes[self.at..].starts_with(word) {
            self.at += word.len();
            Some(Value::Scalar)
        } else {
            None
        }
    }

    fn number(&mut self) -> Option<Value> {
        if self.peek() == Some(b'-') {
            self.bump();
        }
        let digits = |r: &mut Self| {
            let start = r.at;
            while r.peek().is_some_and(|c| c.is_ascii_digit()) {
                r.bump();
            }
            r.at > start
        };
        if self.peek() == Some(b'0') {
            self.bump();
        } else if !digits(self) {
            return None;
        }
        if self.peek() == Some(b'.') {
            self.bump();
            if !digits(self) {
                return None;
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.bump();
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.bump();
            }
            if !digits(self) {
                return None;
            }
        }
        Some(Value::Scalar)
    }
}

/// The module families written for other compositors.
pub const OTHER_COMPOSITORS: [&str; 5] = ["hyprland", "river", "niri", "dwl", "wayfire"];

/// Whether a module entry belongs to another compositor's family.
pub fn other_compositor(module: &str) -> bool {
    module
        .split_once('/')
        .is_some_and(|(family, _)| OTHER_COMPOSITORS.contains(&family))
}

#[cfg(test)]
mod tests;
