//! kanshi's monitor profiles, judged the way kanshi 1.9 reads its
//! configuration.
//!
//! kanshi refuses its whole configuration on the first problem, and then
//! arranges no monitor. To name every file at fault in one pass, each file
//! here is judged on its own: a file stops at its first problem and adds
//! nothing, and the files after it are still read. Undefined aliases are
//! looked for once every file has been read, as kanshi does.
//!
//! - **Syntax**: [`scfg`], ported from libscfg.
//! - **Top level**: `profile [name] { … }`, `output CRITERION …` (a global
//!   output, which may carry `alias $name`) and `include PATH`; anything
//!   else is refused.
//! - **Profiles**: `output` and `...output` (not twice with one criterion,
//!   never with `alias`) and `exec`; anything else is refused.
//! - **Output parameters** follow kanshi's reading: `enable` and `disable`
//!   take no value, `mode`, `position`, `scale`, `transform`,
//!   `adaptive_sync` and `alias` take one (`mode --custom` two). A word
//!   kanshi does not know takes no value when another word follows it, and
//!   is refused otherwise; inside an output's own block every line holds
//!   one known parameter.
//! - **Includes** expand through [`expand`]; each resulting path must be
//!   absolute and name an existing file, not a directory.

mod expand;
mod number;
mod scfg;

use crate::rootfs::{FileKind, FsError, RootFs};
use number::{Tokens, is_float, is_int, strtof};
use scfg::{Directive, c_str};

/// How deep includes may nest before a cycle is assumed.
const MAX_DEPTH: usize = 16;

/// The words of the eight transforms.
const TRANSFORMS: [&str; 8] = [
    "normal",
    "90",
    "180",
    "270",
    "flipped",
    "flipped-90",
    "flipped-180",
    "flipped-270",
];

/// A problem that makes kanshi refuse the configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    /// The file at fault.
    pub path: String,
    /// The line; `None` for a file that cannot be read.
    pub line: Option<u32>,
    /// What is wrong.
    pub message: String,
}

/// An output criterion as written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Criterion {
    /// The file.
    pub path: String,
    /// The line of its `output` directive.
    pub line: u32,
    /// The criterion, up to a NUL byte.
    pub name: String,
    /// The profile it belongs to; `None` for a global output.
    pub profile: Option<String>,
}

/// An `include` directive and what it expanded to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Include {
    /// The file holding it.
    pub path: String,
    /// Its line.
    pub line: u32,
    /// The path as written.
    pub written: String,
    /// The paths it expanded to.
    pub targets: Vec<String>,
}

/// What kanshi makes of a configuration.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Kanshi {
    /// The configuration file.
    pub config: String,
    /// Every file read, in reading order, refused ones included.
    pub files: Vec<String>,
    /// The problems, one per file at most (plus undefined aliases).
    pub refusals: Vec<Refusal>,
    /// The output criteria of the files that were read without problem.
    pub criteria: Vec<Criterion>,
    /// The include directives met.
    pub includes: Vec<Include>,
}

/// A global output: its criterion and alias.
struct Default {
    name: Vec<u8>,
    alias: Option<Vec<u8>>,
}

/// A profile output naming an alias, kept to check it once all is read.
struct AliasUse {
    alias: Vec<u8>,
    path: String,
    line: u32,
    profile: String,
}

/// What one file adds when it is accepted.
#[derive(Default)]
struct Additions {
    defaults: Vec<Default>,
    criteria: Vec<Criterion>,
    aliases: Vec<AliasUse>,
}

struct Reader<'a> {
    fs: &'a RootFs,
    home: Option<&'a str>,
    out: Kanshi,
    defaults: Vec<Default>,
    aliases: Vec<AliasUse>,
    anonymous: usize,
}

impl Kanshi {
    /// Judges the configuration at `config`; `None` when there is nothing
    /// there.
    pub fn load(fs: &RootFs, config: &str, home: Option<&str>) -> Result<Option<Kanshi>, FsError> {
        if fs.kind(config)? == FileKind::Missing {
            return Ok(None);
        }
        let mut reader = Reader {
            fs,
            home,
            out: Kanshi {
                config: config.to_owned(),
                ..Kanshi::default()
            },
            defaults: Vec::new(),
            aliases: Vec::new(),
            anonymous: 0,
        };
        reader.file(config, 0)?;
        for usage in std::mem::take(&mut reader.aliases) {
            if !reader
                .defaults
                .iter()
                .any(|d| d.alias.as_deref() == Some(&usage.alias[..]))
            {
                reader.out.refusals.push(Refusal {
                    path: usage.path,
                    line: Some(usage.line),
                    message: format!(
                        "profile '{}' uses the alias '{}', which is never defined",
                        usage.profile,
                        String::from_utf8_lossy(&usage.alias)
                    ),
                });
            }
        }
        Ok(Some(reader.out))
    }

    /// Whether kanshi refuses the configuration.
    pub fn refused(&self) -> bool {
        !self.refusals.is_empty()
    }
}

fn lossy(bytes: &[u8]) -> String {
    String::from_utf8_lossy(c_str(bytes)).into_owned()
}

impl Reader<'_> {
    fn refuse(&mut self, path: &str, line: Option<u32>, message: impl Into<String>) {
        self.out.refusals.push(Refusal {
            path: path.to_owned(),
            line,
            message: message.into(),
        });
    }

    /// Reads one file; whether it could be read at all.
    fn file(&mut self, path: &str, depth: usize) -> Result<(), FsError> {
        self.out.files.push(path.to_owned());
        let bytes = match self.fs.kind(path)? {
            FileKind::Dir => {
                self.refuse(path, None, "the path is a directory");
                return Ok(());
            }
            _ => match self.fs.read(path) {
                Ok(Some(bytes)) => bytes,
                Ok(None) => {
                    self.refuse(path, None, "the path is not a regular file");
                    return Ok(());
                }
                Err(FsError::Io { source, .. }) => {
                    self.refuse(path, None, format!("the file cannot be read: {source}"));
                    return Ok(());
                }
                Err(e) => return Err(e),
            },
        };
        let directives = match scfg::parse(&bytes) {
            Ok(directives) => directives,
            Err(e) => {
                self.refuse(path, Some(e.line), e.message);
                return Ok(());
            }
        };
        let mut additions = Additions::default();
        for directive in &directives {
            let result = match c_str(&directive.name) {
                b"profile" => self.profile(path, directive, &mut additions),
                b"output" => self.global_output(path, directive, &mut additions),
                b"include" => self.include(path, directive, depth)?,
                name => Err(format!("unknown directive '{}'", lossy(name)).into()),
            };
            if let Err(problem) = result {
                let line = problem.line.unwrap_or(directive.line);
                self.refuse(path, Some(line), problem.message);
                return Ok(());
            }
        }
        self.defaults.extend(additions.defaults);
        self.out.criteria.extend(additions.criteria);
        self.aliases.extend(additions.aliases);
        Ok(())
    }

    fn profile(&mut self, path: &str, dir: &Directive, add: &mut Additions) -> Result<(), Problem> {
        if dir.params.len() > 1 {
            return Err("a profile takes one name at most".into());
        }
        let name = match dir.params.first() {
            Some(name) => lossy(name),
            None => {
                self.anonymous += 1;
                format!("<anonymous profile {}>", self.anonymous)
            }
        };
        let mut seen: Vec<&[u8]> = Vec::new();
        for child in &dir.children {
            match c_str(&child.name) {
                b"output" | b"...output" => {
                    let output = output(child).map_err(|p| p.within(child))?;
                    if output.alias.is_some() {
                        return Err(Problem::at(
                            child,
                            "aliases can only be defined by a global output",
                        ));
                    }
                    let criterion = c_str(&child.params[0]);
                    if seen.contains(&criterion) {
                        return Err(Problem::at(
                            child,
                            format!(
                                "profile '{name}' names the output '{}' twice",
                                lossy(criterion)
                            ),
                        ));
                    }
                    seen.push(criterion);
                    if criterion.first() == Some(&b'$') {
                        add.aliases.push(AliasUse {
                            alias: criterion.to_vec(),
                            path: path.to_owned(),
                            line: child.line,
                            profile: name.clone(),
                        });
                    }
                    add.criteria.push(Criterion {
                        path: path.to_owned(),
                        line: child.line,
                        name: lossy(criterion),
                        profile: Some(name.clone()),
                    });
                }
                b"exec" => {
                    if child.params.is_empty() {
                        return Err(Problem::at(child, "exec needs a command"));
                    }
                }
                other => {
                    return Err(Problem::at(
                        child,
                        format!("unknown directive '{}' in profile '{name}'", lossy(other)),
                    ));
                }
            }
        }
        Ok(())
    }

    fn global_output(
        &mut self,
        path: &str,
        dir: &Directive,
        add: &mut Additions,
    ) -> Result<(), Problem> {
        let output = output(dir)?;
        let name = c_str(&dir.params[0]);
        if name == b"*" {
            return Err("the wildcard output can only be used in a profile".into());
        }
        if name.first() == Some(&b'$') {
            return Err("aliases can only be used in a profile".into());
        }
        let taken = |d: &Default| d.name == name;
        if self.defaults.iter().any(taken) || add.defaults.iter().any(taken) {
            return Err(format!("the global output '{}' is defined twice", lossy(name)).into());
        }
        add.defaults.push(Default {
            name: name.to_vec(),
            alias: output.alias,
        });
        add.criteria.push(Criterion {
            path: path.to_owned(),
            line: dir.line,
            name: lossy(name),
            profile: None,
        });
        Ok(())
    }

    fn include(
        &mut self,
        path: &str,
        dir: &Directive,
        depth: usize,
    ) -> Result<Result<(), Problem>, FsError> {
        let [word] = dir.params.as_slice() else {
            return Ok(Err("include takes exactly one path".into()));
        };
        let written = lossy(word);
        let paths = match expand::expand(self.fs, c_str(word), self.home)? {
            Ok(paths) => paths,
            Err(message) => return Ok(Err(format!("cannot expand '{written}': {message}").into())),
        };
        self.out.includes.push(Include {
            path: path.to_owned(),
            line: dir.line,
            written: written.clone(),
            targets: paths.iter().map(|p| p.path.clone()).collect(),
        });
        for target in &paths {
            let problem = if target.unmatched {
                format!("nothing matches '{}'", target.path)
            } else if !target.path.starts_with('/') {
                format!("'{}' is a relative path", target.path)
            } else {
                match self.fs.kind(&target.path)? {
                    FileKind::Missing => format!("'{}' does not exist", target.path),
                    FileKind::Dir => format!("'{}' is a directory", target.path),
                    _ => continue,
                }
            };
            return Ok(Err(problem.into()));
        }
        if depth >= MAX_DEPTH {
            return Ok(Err("includes nest too deep".into()));
        }
        for target in paths {
            self.file(&target.path, depth + 1)?;
        }
        Ok(Ok(()))
    }
}

/// A problem with a directive: what is wrong and, when it lies in the
/// directive's block, the line there.
struct Problem {
    line: Option<u32>,
    message: String,
}

impl Problem {
    /// A problem on the line of `child`.
    fn at(child: &Directive, message: impl Into<String>) -> Problem {
        Problem {
            line: Some(child.line),
            message: message.into(),
        }
    }

    /// The problem, placed on the line of `child` unless it has a line.
    fn within(self, child: &Directive) -> Problem {
        Problem {
            line: self.line.or(Some(child.line)),
            message: self.message,
        }
    }
}

impl From<String> for Problem {
    fn from(message: String) -> Problem {
        Problem {
            line: None,
            message,
        }
    }
}

impl From<&str> for Problem {
    fn from(message: &str) -> Problem {
        message.to_owned().into()
    }
}

/// The parameters of an output directive that matter here.
struct Output {
    alias: Option<Vec<u8>>,
}

/// Reads an output directive's parameters, inline and in its block.
fn output(dir: &Directive) -> Result<Output, Problem> {
    if dir.params.is_empty() {
        return Err("output needs a criterion".into());
    }
    let mut out = Output { alias: None };
    let mut i = 1;
    while i < dir.params.len() {
        let taken = parameter(&mut out, &dir.params[i], &dir.params[i + 1..])?;
        i += 1 + taken;
    }
    for child in &dir.children {
        let taken =
            parameter(&mut out, &child.name, &child.params).map_err(|m| Problem::at(child, m))?;
        if taken != child.params.len() {
            return Err(Problem::at(
                child,
                "an output block holds one parameter per line",
            ));
        }
    }
    Ok(out)
}

/// One output parameter: how many of the following words it takes.
fn parameter(out: &mut Output, name: &[u8], rest: &[Vec<u8>]) -> Result<usize, String> {
    let name = c_str(name);
    if matches!(name, b"enable" | b"disable") {
        return Ok(0);
    }
    let shown = lossy(name);
    let Some(value) = rest.first().map(|v| c_str(v)) else {
        return Err(format!("the output parameter '{shown}' needs a value"));
    };
    let valid = match name {
        b"mode" => {
            if value == b"preferred" {
                return Ok(1);
            }
            if value == b"--custom" {
                let Some(mode) = rest.get(1).map(|v| c_str(v)) else {
                    return Err("mode --custom needs a mode".into());
                };
                return if is_mode(mode) {
                    Ok(2)
                } else {
                    Err(format!("invalid mode '{}'", lossy(mode)))
                };
            }
            is_mode(value)
        }
        b"position" => is_position(value),
        b"scale" => is_float(value),
        b"transform" => TRANSFORMS.iter().any(|t| t.as_bytes() == value),
        b"adaptive_sync" => matches!(value, b"on" | b"off"),
        b"alias" => {
            if value.first() != Some(&b'$') {
                return Err(format!(
                    "the alias '{}' does not start with $",
                    lossy(value)
                ));
            }
            out.alias = Some(value.to_vec());
            return Ok(1);
        }
        // kanshi skips a word it does not know, taking no value.
        _ => return Ok(0),
    };
    if valid {
        Ok(1)
    } else {
        Err(format!("invalid {shown} '{}'", lossy(value)))
    }
}

/// `WxH[@R[Hz]]`, split the way kanshi splits it.
fn is_mode(value: &[u8]) -> bool {
    let mut tokens = Tokens::new(value);
    let (Some(width), Some(height)) = (tokens.next(b"x"), tokens.next(b"@")) else {
        return false;
    };
    if !is_int(width) || !is_int(height) {
        return false;
    }
    match tokens.next(b"") {
        None => true,
        Some(refresh) => {
            let float = strtof(refresh);
            let rest = &refresh[float.end..];
            !float.range_error && (rest.is_empty() || rest == b"Hz")
        }
    }
}

/// `X,Y`, split the way kanshi splits it.
fn is_position(value: &[u8]) -> bool {
    let mut tokens = Tokens::new(value);
    match (tokens.next(b","), tokens.next(b"")) {
        (Some(x), Some(y)) => is_int(x) && is_int(y),
        _ => false,
    }
}

#[cfg(test)]
mod tests;
