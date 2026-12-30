//! kanshi's monitor profiles, judged the way a given kanshi release reads
//! its configuration ([`Kanshi::load_as`]); [`Kanshi::load`] reads it as
//! kanshi 1.9 does.
//!
//! kanshi refuses its whole configuration on the first problem, and then
//! arranges no monitor. To name every file at fault in one pass, each file
//! here is judged on its own: a file stops at its first problem and adds
//! nothing, and the files after it are still read. Undefined aliases are
//! looked for once every file has been read, as kanshi does (from 1.7).
//!
//! - **Syntax**: from 1.6, [`scfg`], ported from libscfg; before 1.6,
//!   kanshi's own tokenizer ([`legacy`]): no escapes, double quotes (single
//!   quotes too from 1.3), `#` comments wherever a token starts, and
//!   `include` and `exec` reading the rest of their line.
//! - **Top level**: `profile [name] { … }`, `output CRITERION …` (from 1.7:
//!   a global output, which may carry `alias $name`) and `include PATH`;
//!   anything else is refused. Before 1.6 a bare `{` opens a nameless
//!   profile.
//! - **Profiles**: `output` and `...output` (from 1.9; from 1.7 not twice
//!   with one criterion, never with `alias`) and `exec`; anything else is
//!   refused.
//! - **Output parameters** follow kanshi's reading: `enable` and `disable`
//!   take no value, `mode`, `position`, `scale`, `transform`,
//!   `adaptive_sync` (from 1.4) and `alias` (from 1.7) take one (`mode
//!   --custom`, from 1.5, two; `mode preferred` from 1.9). From 1.6 a word
//!   kanshi does not know takes no value when another word follows it, and
//!   is refused otherwise; inside an output's own block every line holds
//!   one known parameter. Before 1.6 an unknown word is refused, a word
//!   left without its value at the end of the line is dropped, and an
//!   output has no block.
//! - **Version gates**: a directive or parameter the release does not know
//!   yet is refused with a message naming the first release that accepts
//!   it.
//! - **Includes** expand through [`expand`]; each resulting path must be
//!   absolute and name an existing file, not a directory.

mod expand;
mod legacy;
mod number;
mod scfg;

use crate::rootfs::{FileKind, FsError, RootFs};
use crate::version::Version;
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

/// The kanshi release line whose reading is modelled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum KanshiVersion {
    /// kanshi 1.2: `include`, the legacy tokenizer with double quotes.
    V1_2,
    /// kanshi 1.3: single quotes.
    V1_3,
    /// kanshi 1.4: `adaptive_sync`.
    V1_4,
    /// kanshi 1.5: `mode --custom`.
    V1_5,
    /// kanshi 1.6: the scfg syntax.
    V1_6,
    /// kanshi 1.7: global outputs, aliases, duplicate outputs refused.
    V1_7,
    /// kanshi 1.8: criteria matched with fnmatch(3).
    V1_8,
    /// kanshi 1.9: `mode preferred` and `...output`.
    V1_9,
}

impl KanshiVersion {
    /// Every release line, oldest first.
    pub const ALL: [KanshiVersion; 8] = [
        KanshiVersion::V1_2,
        KanshiVersion::V1_3,
        KanshiVersion::V1_4,
        KanshiVersion::V1_5,
        KanshiVersion::V1_6,
        KanshiVersion::V1_7,
        KanshiVersion::V1_8,
        KanshiVersion::V1_9,
    ];

    /// The release line, such as `1.5`.
    pub fn name(self) -> &'static str {
        match self {
            KanshiVersion::V1_2 => "1.2",
            KanshiVersion::V1_3 => "1.3",
            KanshiVersion::V1_4 => "1.4",
            KanshiVersion::V1_5 => "1.5",
            KanshiVersion::V1_6 => "1.6",
            KanshiVersion::V1_7 => "1.7",
            KanshiVersion::V1_8 => "1.8",
            KanshiVersion::V1_9 => "1.9",
        }
    }

    /// The line's first upstream version, such as `1.5.0`.
    pub fn first(self) -> &'static str {
        match self {
            KanshiVersion::V1_2 => "1.2.0",
            KanshiVersion::V1_3 => "1.3.0",
            KanshiVersion::V1_4 => "1.4.0",
            KanshiVersion::V1_5 => "1.5.0",
            KanshiVersion::V1_6 => "1.6.0",
            KanshiVersion::V1_7 => "1.7.0",
            KanshiVersion::V1_8 => "1.8.0",
            KanshiVersion::V1_9 => "1.9.0",
        }
    }

    /// The upstream part of a recorded package version: the epoch (up to
    /// the first `:`) and the Debian revision or rpm release (from the
    /// last `-` after that) dropped.
    pub fn upstream(recorded: &str) -> &str {
        let rest = recorded.split_once(':').map_or(recorded, |(_, rest)| rest);
        rest.rsplit_once('-').map_or(rest, |(upstream, _)| upstream)
    }

    /// The release line of a version recorded by dpkg, by Debian order;
    /// `None` when it is unknown (invalid, or older than 1.2.0).
    pub fn from_debian(recorded: &str) -> Option<KanshiVersion> {
        Version::parse(recorded).ok()?;
        let upstream = Version::parse(KanshiVersion::upstream(recorded)).ok()?;
        KanshiVersion::highest(|gate| Version::parse(gate).is_ok_and(|gate| upstream >= gate))
    }

    /// The release line of a version recorded by rpm
    /// (`[epoch:]version-release`), by rpm's order; `None` when it is
    /// unknown (empty, or older than 1.2.0).
    pub fn from_rpm(recorded: &str) -> Option<KanshiVersion> {
        let upstream = KanshiVersion::upstream(recorded);
        if upstream.is_empty() {
            return None;
        }
        KanshiVersion::highest(|gate| {
            crate::rpmdb::vercmp(upstream, gate) != std::cmp::Ordering::Less
        })
    }

    /// The highest line whose first version `reached` accepts.
    fn highest(reached: impl Fn(&str) -> bool) -> Option<KanshiVersion> {
        KanshiVersion::ALL
            .iter()
            .rev()
            .find(|v| reached(v.first()))
            .copied()
    }

    /// Whether this line reads the legacy (pre-scfg) syntax.
    fn legacy(self) -> bool {
        self < KanshiVersion::V1_6
    }
}

/// The grammar a file is read with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Grammar {
    /// kanshi's own tokenizer, before 1.6.
    Legacy,
    /// scfg, from 1.6.
    Scfg,
}

/// The forms of the `include` line regolith-displayd's init script writes
/// as the whole configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Form {
    /// The unquoted line, read alike by every kanshi.
    Plain,
    /// The backslash-escaped line written for kanshi before 1.6.
    Legacy,
    /// The quoted line written for kanshi 1.6 and later.
    Scfg,
}

impl Form {
    /// The grammar the line was written for; `None` for either.
    pub fn grammar(self) -> Option<Grammar> {
        match self {
            Form::Plain => None,
            Form::Legacy => Some(Grammar::Legacy),
            Form::Scfg => Some(Grammar::Scfg),
        }
    }
}

/// The lines regolith-displayd's init script writes as the whole kanshi
/// configuration for the profile directory `dir`, each with its form: the
/// plain line when every byte of `dir` is safe, else the legacy and the
/// scfg lines. None for a directory holding a newline, which the script
/// refuses.
pub fn displayd_lines(dir: &[u8]) -> Vec<(Form, Vec<u8>)> {
    let safe = |b: u8| b.is_ascii_alphanumeric() || b"_./+,:@%=-".contains(&b);
    let line = |middle: &[u8], tail: &[u8]| [b"include ".as_slice(), middle, tail].concat();
    if dir.contains(&b'\n') {
        return Vec::new();
    }
    if dir.iter().all(|&b| safe(b)) {
        return vec![(Form::Plain, line(dir, b"/*"))];
    }
    let mut legacy = Vec::new();
    for &b in dir {
        if b"\\*?[".contains(&b) {
            legacy.extend_from_slice(b"\\\\\\");
        } else if !safe(b) {
            legacy.push(b'\\');
        }
        legacy.push(b);
    }
    let mut pattern = Vec::new();
    for &b in dir {
        match b {
            b'\\' => pattern.extend_from_slice(b"\\\\"),
            b'*' | b'?' | b'[' => pattern.extend_from_slice(&[b'\\', b]),
            b => pattern.push(b),
        }
    }
    let scfg = if !dir.contains(&b'\'') {
        let mut quoted = Vec::new();
        for &b in &pattern {
            match b {
                b'\\' => quoted.extend_from_slice(b"\\\\"),
                b'"' | b'$' | b'`' => quoted.extend_from_slice(&[b'\\', b]),
                b => quoted.push(b),
            }
        }
        line(&[b"'\"".as_slice(), &quoted, b"\"/*'"].concat(), b"")
    } else {
        let mut shell = vec![b'\''];
        for &b in &pattern {
            if b == b'\'' {
                shell.extend_from_slice(b"'\\''");
            } else {
                shell.push(b);
            }
        }
        shell.extend_from_slice(b"'/*");
        let mut quoted = vec![b'"'];
        for b in shell {
            match b {
                b'\\' => quoted.extend_from_slice(b"\\\\"),
                b'"' => quoted.extend_from_slice(b"\\\""),
                b => quoted.push(b),
            }
        }
        quoted.push(b'"');
        line(&quoted, b"")
    };
    vec![(Form::Legacy, line(&legacy, b"/*")), (Form::Scfg, scfg)]
}

/// The form of the line `content` holds when it is exactly (one trailing
/// newline aside) a line regolith-displayd writes for `dir`.
pub fn displayd_form(content: &[u8], dir: &[u8]) -> Option<Form> {
    let line = content.strip_suffix(b"\n").unwrap_or(content);
    displayd_lines(dir)
        .into_iter()
        .find(|(_, generated)| generated == line)
        .map(|(form, _)| form)
}

/// How a configuration is read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reading {
    /// The release line.
    pub version: KanshiVersion,
    /// The version messages name as installed, such as `1.5.1`.
    pub shown: String,
    /// The form of the regolith-displayd line the configuration file is,
    /// when it is one: the file is then read with the grammar the line was
    /// written for, and nothing is reported against it (the files it
    /// includes are judged as usual).
    pub generated: Option<Form>,
}

impl Reading {
    /// A plain reading of `version`, named by its line.
    pub fn new(version: KanshiVersion) -> Reading {
        Reading {
            version,
            shown: version.name().to_owned(),
            generated: None,
        }
    }
}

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

/// A profile output criterion that kanshi before 1.6 reads otherwise than
/// kanshi 1.6 and later, in a file that was accepted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Differing {
    /// The file.
    pub path: String,
    /// The line of its `output` directive.
    pub line: u32,
    /// The profile it belongs to.
    pub profile: String,
    /// The criterion as the legacy tokenizer reads it.
    pub legacy: String,
    /// The criterion as scfg reads it.
    pub scfg: String,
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
    /// The criteria, of files read without problem, whose two readings
    /// differ (before 1.6 only).
    pub differing: Vec<Differing>,
    /// The profiles of the files that were read without problem, in
    /// kanshi's reading order (an include's files where the include
    /// stands, depth first).
    pub profiles: Vec<Profile>,
    /// The global outputs (from 1.7) of the files that were read without
    /// problem, in reading order.
    pub globals: Vec<GlobalOutput>,
}

/// An output parameter a profile output sets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Setting {
    /// `enable`.
    Enable,
    /// `disable`.
    Disable,
    /// `mode`.
    Mode,
    /// `position`.
    Position,
    /// `scale`.
    Scale,
    /// `transform`.
    Transform,
    /// `adaptive_sync`.
    AdaptiveSync,
}

/// An `output` or `...output` directive of a profile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileOutput {
    /// The file.
    pub path: String,
    /// The line of the directive.
    pub line: u32,
    /// The criterion as written, up to a NUL byte (`$name` unresolved).
    pub criterion: String,
    /// Whether it is an `...output` directive.
    pub flexible: bool,
    /// The parameters it carries, in the order written (inline, then its
    /// block).
    pub settings: Vec<Setting>,
    /// The value of its last `mode` parameter, as written (`--custom`
    /// dropped); `None` when it sets no mode.
    pub mode: Option<String>,
    /// The value of its last `transform` parameter; `None` when it sets
    /// none.
    pub transform: Option<String>,
    /// The value of its last `scale` parameter, as written; `None` when it
    /// sets none.
    pub scale: Option<String>,
}

/// A profile, with its outputs in file order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profile {
    /// The file.
    pub path: String,
    /// The line of its `profile` directive (or of its bare `{`).
    pub line: u32,
    /// Its name, or `<anonymous profile N>`.
    pub name: String,
    /// Its outputs, in file order.
    pub outputs: Vec<ProfileOutput>,
    /// Scale values on the profile's outputs, in written order.
    pub scales: Vec<String>,
}

/// A global `output` directive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GlobalOutput {
    /// The file.
    pub path: String,
    /// The line of the directive.
    pub line: u32,
    /// Its criterion.
    pub name: String,
    /// The alias it defines.
    pub alias: Option<String>,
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
    differing: Vec<Differing>,
    /// Profiles and global outputs, each with its place in reading order.
    profiles: Vec<(usize, Profile)>,
    globals: Vec<(usize, GlobalOutput)>,
}

/// The release a file is judged by, and the version messages name.
#[derive(Clone, Copy)]
struct Gate<'s> {
    level: KanshiVersion,
    shown: &'s str,
}

impl Gate<'_> {
    /// The refusal of a directive that needs `first`.
    fn directive(&self, name: &str, first: KanshiVersion) -> String {
        format!(
            "the directive '{name}' needs kanshi {} or newer; the installed kanshi is {}",
            first.first(),
            self.shown
        )
    }

    /// The refusal of an output parameter that needs `first`.
    fn parameter(&self, name: &str, first: KanshiVersion) -> String {
        format!(
            "the output parameter '{name}' needs kanshi {} or newer; the installed kanshi is {}",
            first.first(),
            self.shown
        )
    }
}

struct Reader<'a> {
    fs: &'a RootFs,
    home: Option<&'a str>,
    reading: &'a Reading,
    out: Kanshi,
    defaults: Vec<Default>,
    aliases: Vec<AliasUse>,
    anonymous: usize,
    /// The profiles and global outputs met so far, numbered in the order
    /// they are read, which differs from the order files are accepted in.
    sequence: usize,
    profiles: Vec<(usize, Profile)>,
    globals: Vec<(usize, GlobalOutput)>,
}

impl Kanshi {
    /// Judges the configuration at `config` the way kanshi 1.9 reads it;
    /// `None` when there is nothing there.
    pub fn load(fs: &RootFs, config: &str, home: Option<&str>) -> Result<Option<Kanshi>, FsError> {
        Kanshi::load_as(fs, config, home, KanshiVersion::V1_9)
    }

    /// Judges the configuration at `config` the way kanshi of the given
    /// release line reads it; `None` when there is nothing there.
    pub fn load_as(
        fs: &RootFs,
        config: &str,
        home: Option<&str>,
        version: KanshiVersion,
    ) -> Result<Option<Kanshi>, FsError> {
        Kanshi::read(fs, config, home, &Reading::new(version))
    }

    /// Judges the configuration at `config` as `reading` says; `None` when
    /// there is nothing there.
    pub fn read(
        fs: &RootFs,
        config: &str,
        home: Option<&str>,
        reading: &Reading,
    ) -> Result<Option<Kanshi>, FsError> {
        if fs.kind(config)? == FileKind::Missing {
            return Ok(None);
        }
        let mut reader = Reader {
            fs,
            home,
            reading,
            out: Kanshi {
                config: config.to_owned(),
                ..Kanshi::default()
            },
            defaults: Vec::new(),
            aliases: Vec::new(),
            anonymous: 0,
            sequence: 0,
            profiles: Vec::new(),
            globals: Vec::new(),
        };
        reader.file(config, 0)?;
        reader.profiles.sort_by_key(|(at, _)| *at);
        reader.globals.sort_by_key(|(at, _)| *at);
        reader.out.profiles = std::mem::take(&mut reader.profiles)
            .into_iter()
            .map(|(_, p)| p)
            .collect();
        reader.out.globals = std::mem::take(&mut reader.globals)
            .into_iter()
            .map(|(_, g)| g)
            .collect();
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

/// A reading as findings write it: each word in double quotes, `\` and `"`
/// escaped, joined by spaces.
pub fn quote_words<W: AsRef<[u8]>>(words: &[W]) -> String {
    words
        .iter()
        .map(|word| {
            let text = String::from_utf8_lossy(word.as_ref());
            format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
        })
        .collect::<Vec<_>>()
        .join(" ")
}

impl Reader<'_> {
    /// Whether `path` is the configuration file regolith-displayd wrote.
    fn generated(&self, path: &str, depth: usize) -> bool {
        depth == 0 && self.reading.generated.is_some() && path == self.out.config
    }

    fn refuse(&mut self, path: &str, line: Option<u32>, message: impl Into<String>) {
        if self.reading.generated.is_some() && path == self.out.config {
            return;
        }
        self.out.refusals.push(Refusal {
            path: path.to_owned(),
            line,
            message: message.into(),
        });
    }

    /// The grammar and the release line `path` is read with.
    fn grammar(&self, path: &str, depth: usize) -> (Grammar, KanshiVersion) {
        let level = self.reading.version;
        let installed = if level.legacy() {
            Grammar::Legacy
        } else {
            Grammar::Scfg
        };
        if !self.generated(path, depth) {
            return (installed, level);
        }
        match self.reading.generated.and_then(Form::grammar) {
            Some(Grammar::Legacy) => (Grammar::Legacy, level.min(KanshiVersion::V1_5)),
            Some(Grammar::Scfg) => (Grammar::Scfg, level.max(KanshiVersion::V1_6)),
            None => (installed, level),
        }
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
        let (grammar, level) = self.grammar(path, depth);
        let shown = self.reading.shown.clone();
        let gate = Gate {
            level,
            shown: &shown,
        };
        let mut additions = Additions::default();
        let result = match grammar {
            Grammar::Legacy => self.legacy(path, &bytes, depth, gate, &mut additions)?,
            Grammar::Scfg => self.scfg_file(path, &bytes, depth, gate, &mut additions)?,
        };
        if let Err(problem) = result {
            self.refuse(path, problem.line, problem.message);
            return Ok(());
        }
        if self.generated(path, depth) {
            additions.differing.clear();
        }
        self.defaults.extend(additions.defaults);
        self.out.criteria.extend(additions.criteria);
        self.out.differing.extend(additions.differing);
        self.aliases.extend(additions.aliases);
        self.profiles.extend(additions.profiles);
        self.globals.extend(additions.globals);
        Ok(())
    }

    /// The next place in reading order.
    fn next_place(&mut self) -> usize {
        self.sequence += 1;
        self.sequence
    }

    /// Reads a file in the scfg syntax.
    fn scfg_file(
        &mut self,
        path: &str,
        bytes: &[u8],
        depth: usize,
        gate: Gate<'_>,
        add: &mut Additions,
    ) -> Result<Result<(), Problem>, FsError> {
        let directives = match scfg::parse(bytes) {
            Ok(directives) => directives,
            Err(e) => {
                return Ok(Err(Problem {
                    line: Some(e.line),
                    message: e.message,
                }));
            }
        };
        for directive in &directives {
            let result = match c_str(&directive.name) {
                b"profile" => self.profile(path, directive, gate, add),
                b"output" if gate.level < KanshiVersion::V1_7 => {
                    Err(Problem::from(gate.directive("output", KanshiVersion::V1_7)))
                }
                b"output" => self.global_output(path, directive, gate, add),
                b"include" => self.include(path, directive, depth)?,
                name => Err(format!("unknown directive '{}'", lossy(name)).into()),
            };
            if let Err(problem) = result {
                return Ok(Err(problem.within(directive)));
            }
        }
        Ok(Ok(()))
    }

    /// The name of a profile, numbering nameless ones in reading order.
    fn profile_name(&mut self, name: Option<&[u8]>) -> String {
        match name {
            Some(name) => lossy(name),
            None => {
                self.anonymous += 1;
                format!("<anonymous profile {}>", self.anonymous)
            }
        }
    }

    fn profile(
        &mut self,
        path: &str,
        dir: &Directive,
        gate: Gate<'_>,
        add: &mut Additions,
    ) -> Result<(), Problem> {
        if dir.params.len() > 1 {
            return Err("a profile takes one name at most".into());
        }
        let name = self.profile_name(dir.params.first().map(Vec::as_slice));
        let place = self.next_place();
        let aliases = gate.level >= KanshiVersion::V1_7;
        let mut seen: Vec<&[u8]> = Vec::new();
        let mut outputs = Vec::new();
        let mut scales = Vec::new();
        for child in &dir.children {
            match c_str(&child.name) {
                b"...output" if gate.level < KanshiVersion::V1_9 => {
                    return Err(Problem::at(
                        child,
                        gate.directive("...output", KanshiVersion::V1_9),
                    ));
                }
                b"output" | b"...output" => {
                    let output = output(child, gate).map_err(|p| p.within(child))?;
                    if output.alias.is_some() {
                        return Err(Problem::at(
                            child,
                            "aliases can only be defined by a global output",
                        ));
                    }
                    let criterion = c_str(&child.params[0]);
                    if gate.level >= KanshiVersion::V1_7 && seen.contains(&criterion) {
                        return Err(Problem::at(
                            child,
                            format!(
                                "profile '{name}' names the output '{}' twice",
                                lossy(criterion)
                            ),
                        ));
                    }
                    seen.push(criterion);
                    if aliases && criterion.first() == Some(&b'$') {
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
                    let scale = output.scales.last().cloned();
                    scales.extend(output.scales);
                    outputs.push(ProfileOutput {
                        path: path.to_owned(),
                        line: child.line,
                        criterion: lossy(criterion),
                        flexible: c_str(&child.name) == b"...output",
                        settings: output.settings,
                        mode: output.mode,
                        transform: output.transform,
                        scale,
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
        add.profiles.push((
            place,
            Profile {
                path: path.to_owned(),
                line: dir.line,
                name,
                outputs,
                scales,
            },
        ));
        Ok(())
    }

    fn global_output(
        &mut self,
        path: &str,
        dir: &Directive,
        gate: Gate<'_>,
        add: &mut Additions,
    ) -> Result<(), Problem> {
        let output = output(dir, gate)?;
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
        let place = self.next_place();
        add.globals.push((
            place,
            GlobalOutput {
                path: path.to_owned(),
                line: dir.line,
                name: lossy(name),
                alias: output.alias.as_deref().map(lossy),
            },
        ));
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
        self.include_word(path, dir.line, c_str(word), depth)
    }

    /// Expands an include path and reads what it names.
    fn include_word(
        &mut self,
        path: &str,
        line: u32,
        word: &[u8],
        depth: usize,
    ) -> Result<Result<(), Problem>, FsError> {
        let written = lossy(word);
        let paths = match expand::expand(self.fs, word, self.home)? {
            Ok(paths) => paths,
            Err(message) => return Ok(Err(format!("cannot expand '{written}': {message}").into())),
        };
        self.out.includes.push(Include {
            path: path.to_owned(),
            line,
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

    /// A problem on `line`.
    fn on(line: u32, message: impl Into<String>) -> Problem {
        Problem {
            line: Some(line),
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
#[derive(Default)]
struct Output {
    alias: Option<Vec<u8>>,
    /// The parameters set, in the order written.
    settings: Vec<Setting>,
    scales: Vec<String>,
    /// The last mode and transform values.
    mode: Option<String>,
    transform: Option<String>,
}

/// Reads an output directive's parameters, inline and in its block.
fn output(dir: &Directive, gate: Gate<'_>) -> Result<Output, Problem> {
    if dir.params.is_empty() {
        return Err("output needs a criterion".into());
    }
    let mut out = Output::default();
    let mut i = 1;
    while i < dir.params.len() {
        let taken = parameter(&mut out, &dir.params[i], &dir.params[i + 1..], gate)?;
        i += 1 + taken;
    }
    for child in &dir.children {
        let taken = parameter(&mut out, &child.name, &child.params, gate)
            .map_err(|m| Problem::at(child, m))?;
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
fn parameter(
    out: &mut Output,
    name: &[u8],
    rest: &[Vec<u8>],
    gate: Gate<'_>,
) -> Result<usize, String> {
    let name = c_str(name);
    match name {
        b"enable" => {
            out.settings.push(Setting::Enable);
            return Ok(0);
        }
        b"disable" => {
            out.settings.push(Setting::Disable);
            return Ok(0);
        }
        _ => {}
    }
    if name == b"alias" && gate.level < KanshiVersion::V1_7 {
        return Err(gate.parameter("alias", KanshiVersion::V1_7));
    }
    let shown = lossy(name);
    let Some(value) = rest.first().map(|v| c_str(v)) else {
        return Err(format!("the output parameter '{shown}' needs a value"));
    };
    let (valid, setting) = match name {
        b"mode" => {
            if value == b"preferred" {
                if gate.level < KanshiVersion::V1_9 {
                    return Err(gate.parameter("mode preferred", KanshiVersion::V1_9));
                }
                out.settings.push(Setting::Mode);
                out.mode = Some(lossy(value));
                return Ok(1);
            }
            if value == b"--custom" {
                let Some(mode) = rest.get(1).map(|v| c_str(v)) else {
                    return Err("mode --custom needs a mode".into());
                };
                return if is_mode(mode) {
                    out.settings.push(Setting::Mode);
                    out.mode = Some(lossy(mode));
                    Ok(2)
                } else {
                    Err(format!("invalid mode '{}'", lossy(mode)))
                };
            }
            (is_mode(value), Setting::Mode)
        }
        b"position" => (is_position(value), Setting::Position),
        b"scale" => (is_float(value), Setting::Scale),
        b"transform" => (is_transform(value), Setting::Transform),
        b"adaptive_sync" => (is_switch(value), Setting::AdaptiveSync),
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
        out.settings.push(setting);
        match setting {
            Setting::Scale => out.scales.push(lossy(value)),
            Setting::Mode => out.mode = Some(lossy(value)),
            Setting::Transform => out.transform = Some(lossy(value)),
            _ => {}
        }
        Ok(1)
    } else {
        Err(format!("invalid {shown} '{}'", lossy(value)))
    }
}

/// One of the eight transforms.
fn is_transform(value: &[u8]) -> bool {
    TRANSFORMS.iter().any(|t| t.as_bytes() == value)
}

/// `on` or `off`.
fn is_switch(value: &[u8]) -> bool {
    matches!(value, b"on" | b"off")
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
