//! swayidle 1.9's configuration file, read statically: which file it
//! loads, and what each line does to the handlers its command line set up.
//!
//! swayidle reads its arguments first, then one file. A line is skipped
//! when it is empty or starts with `#`. Its keyword is the text before the
//! first space (a tab does not end it), matched case-sensitively as a
//! prefix of `timeout`, `before-sleep`, `after-resume`, `lock`, `unlock`
//! and `idlehint`, in that order; a line that starts with a space is thus a
//! `timeout` line. The whole line is split into words by `wordexp`, which
//! refuses an unquoted `|&;<>(){}` and an unbalanced quote, and expands
//! variables and substitutions. The first line swayidle refuses ends it
//! before anything is armed. Nothing here starts a program: substitutions
//! are not run, and variables come from the session model.

use doctor_core::session::env::{Value as EnvValue, Vars};
use doctor_core::session::join;
use doctor_core::{FileKind, FsError, RootFs};

/// The keywords, in the order swayidle tries them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Keyword {
    Timeout,
    BeforeSleep,
    AfterResume,
    Lock,
    Unlock,
    Idlehint,
}

const KEYWORDS: [(&str, Keyword); 6] = [
    ("timeout", Keyword::Timeout),
    ("before-sleep", Keyword::BeforeSleep),
    ("after-resume", Keyword::AfterResume),
    ("lock", Keyword::Lock),
    ("unlock", Keyword::Unlock),
    ("idlehint", Keyword::Idlehint),
];

impl Keyword {
    /// The keyword's full name.
    pub fn name(self) -> &'static str {
        KEYWORDS
            .iter()
            .find(|(_, k)| *k == self)
            .map_or("", |(name, _)| name)
    }

    /// Whether a line of this keyword replaces the handler of the same
    /// name that the command line set up.
    pub fn replaces(self) -> bool {
        matches!(
            self,
            Keyword::BeforeSleep | Keyword::AfterResume | Keyword::Lock
        )
    }

    /// The keyword a line's leading text selects: the first whose name it
    /// is a prefix of (the empty text selects `timeout`).
    fn matching(written: &str) -> Option<Keyword> {
        KEYWORDS
            .iter()
            .find(|(name, _)| name.starts_with(written))
            .map(|(_, k)| *k)
    }
}

/// Why `wordexp` refuses a line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ShellError {
    /// An unquoted `|`, `&`, `;`, `<`, `>`, `(`, `)`, `{` or `}`.
    IllegalCharacter(char),
    /// An unbalanced quote, substitution or brace.
    Syntax,
}

/// Why swayidle stops at a line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Fatal {
    /// The keyword is none of swayidle's.
    UnknownKeyword,
    /// The line is not valid shell words.
    Shell(ShellError),
    /// A `timeout` line with fewer than two words after its keyword.
    TooFewWords,
    /// Seconds that are not a number.
    BadSeconds(String),
    /// A handler keyword without its command.
    MissingCommand,
    /// An `idlehint` line without its number.
    MissingNumber,
    /// A second `idlehint` line.
    SecondIdlehint,
}

impl Fatal {
    /// Why, in words.
    pub fn explain(&self) -> String {
        match self {
            Fatal::UnknownKeyword => "it is not a keyword swayidle knows".into(),
            Fatal::Shell(ShellError::IllegalCharacter(c)) => {
                format!("the unquoted `{c}` is a character swayidle's word splitting refuses")
            }
            Fatal::Shell(ShellError::Syntax) => {
                "the line has an unbalanced quote, which swayidle's word splitting refuses".into()
            }
            Fatal::TooFewWords => "a timeout needs its seconds and a command".into(),
            Fatal::BadSeconds(word) => {
                format!("\"{word}\" is not a number of seconds")
            }
            Fatal::MissingCommand => "the command is missing".into(),
            Fatal::MissingNumber => "the number of seconds is missing".into(),
            Fatal::SecondIdlehint => "swayidle takes only one idlehint".into(),
        }
    }
}

/// A line that arms or replaces something.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Judged {
    /// Its physical line.
    pub line: u32,
    /// What it is.
    pub keyword: Keyword,
}

/// What a file does to Regolith's swayidle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Outcome {
    /// swayidle exits at this line.
    Fatal {
        /// The physical line.
        line: u32,
        /// The keyword as written: the text before the first space.
        written: String,
        /// The first word of the line, for a line that starts with a space.
        first_word: Option<String>,
        /// Why.
        why: Fatal,
    },
    /// The lines that add or replace handlers, in file order; lines that
    /// change nothing are left out.
    Lines(Vec<Judged>),
}

impl Outcome {
    /// Whether a line replaces the command line's `before-sleep`.
    pub fn replaces_before_sleep(&self) -> bool {
        matches!(self, Outcome::Lines(lines) if lines.iter().any(|l| l.keyword == Keyword::BeforeSleep))
    }

    /// Whether swayidle exits on the file.
    pub fn is_fatal(&self) -> bool {
        matches!(self, Outcome::Fatal { .. })
    }
}

/// What a variable holds in swayidle's environment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Var {
    /// Set to this text.
    Set(String),
    /// Not set.
    Unset,
    /// Set by a line the doctor cannot follow.
    Unknown,
}

/// The variables of a session scope, for word expansion.
pub(super) fn lookup(vars: &Vars, name: &str) -> Var {
    match vars.get(name).map(|v| &v.value) {
        Some(EnvValue::Set(text)) => Var::Set(text.clone()),
        Some(EnvValue::Unknown) => Var::Unknown,
        None => Var::Unset,
    }
}

/// One word after expansion. `None` stands for text the doctor cannot know
/// (a substitution, or a variable it cannot follow), which still makes a
/// word.
type Word = Option<String>;

/// The word being built.
struct Builder {
    words: Vec<Word>,
    text: String,
    known: bool,
    started: bool,
}

impl Builder {
    fn new() -> Self {
        Builder {
            words: Vec::new(),
            text: String::new(),
            known: true,
            started: false,
        }
    }

    fn push(&mut self, c: char) {
        self.text.push(c);
        self.started = true;
    }

    fn quoted(&mut self, text: &str) {
        self.text.push_str(text);
        self.started = true;
    }

    fn unknown(&mut self) {
        self.known = false;
        self.started = true;
    }

    fn end(&mut self) {
        if self.started {
            let text = std::mem::take(&mut self.text);
            self.words.push(self.known.then_some(text));
        }
        self.text.clear();
        self.known = true;
        self.started = false;
    }

    /// An unquoted expansion: its value is split at blanks.
    fn split(&mut self, value: &str) {
        for (index, field) in value.split([' ', '\t', '\n']).enumerate() {
            if index > 0 {
                // A blank ends the word; consecutive blanks make no empty
                // words, since `end` keeps only started ones.
                self.end();
            }
            if !field.is_empty() {
                self.quoted(field);
            }
        }
    }
}

/// The end of a `$(…)` or `` `…` `` substitution starting after its
/// opening, or `None` when it is not closed.
fn substitution_end(chars: &[char], mut i: usize, close: char) -> Option<usize> {
    let mut depth = 1usize;
    while i < chars.len() {
        match chars[i] {
            '\\' => i += 1,
            '\'' if close == ')' => {
                i += 1;
                while i < chars.len() && chars[i] != '\'' {
                    i += 1;
                }
                if i >= chars.len() {
                    return None;
                }
            }
            '"' if close == ')' => {
                i += 1;
                while i < chars.len() && chars[i] != '"' {
                    if chars[i] == '\\' {
                        i += 1;
                    }
                    i += 1;
                }
                if i >= chars.len() {
                    return None;
                }
            }
            '(' if close == ')' => depth += 1,
            c if c == close => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// A `$` expansion starting at `chars[i] == '$'`: where it ends, and what
/// it gives (`Some(Var)` for a variable, `None` for a substitution). A `$`
/// that starts nothing is a plain character.
fn dollar(chars: &[char], i: usize) -> Result<Option<(usize, Option<Var>, String)>, ShellError> {
    let next = chars.get(i + 1).copied();
    match next {
        Some('(') => {
            let end = substitution_end(chars, i + 2, ')').ok_or(ShellError::Syntax)?;
            Ok(Some((end + 1, None, String::new())))
        }
        Some('{') => {
            let close = chars[i + 2..]
                .iter()
                .position(|c| *c == '}')
                .ok_or(ShellError::Syntax)?;
            let name: String = chars[i + 2..i + 2 + close].iter().collect();
            let plain = !name.is_empty()
                && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                && !name.starts_with(|c: char| c.is_ascii_digit());
            Ok(Some((i + 3 + close, plain.then_some(Var::Unset), name)))
        }
        Some(c) if c.is_ascii_alphabetic() || c == '_' => {
            let mut end = i + 1;
            while end < chars.len() && (chars[end].is_ascii_alphanumeric() || chars[end] == '_') {
                end += 1;
            }
            let name: String = chars[i + 1..end].iter().collect();
            Ok(Some((end, Some(Var::Unset), name)))
        }
        Some(c) if c.is_ascii_digit() || c == '@' || c == '*' => {
            // Positional parameters are empty in swayidle's expansion.
            Ok(Some((i + 2, Some(Var::Set(String::new())), String::new())))
        }
        Some('#') => Ok(Some((i + 2, Some(Var::Set("0".into())), String::new()))),
        Some('$' | '!' | '?' | '-') => Ok(Some((i + 2, None, String::new()))),
        _ => Ok(None),
    }
}

/// Splits a line into words as `wordexp` does without flags. `env` gives
/// the variables; substitutions give words of unknown text.
pub(super) fn words(line: &str, env: &dyn Fn(&str) -> Var) -> Result<Vec<Word>, ShellError> {
    let chars: Vec<char> = line.chars().collect();
    let mut b = Builder::new();
    let resolve = |found: Option<Var>, name: &str| -> Option<Var> {
        match found {
            Some(Var::Unset) if !name.is_empty() => Some(env(name)),
            other => other,
        }
    };
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        match c {
            '|' | '&' | ';' | '<' | '>' | '(' | ')' | '{' | '}' | '\n' => {
                return Err(ShellError::IllegalCharacter(c));
            }
            ' ' | '\t' => b.end(),
            '\\' => {
                let next = chars.get(i + 1).ok_or(ShellError::Syntax)?;
                b.push(*next);
                i += 1;
            }
            '\'' => {
                let close = chars[i + 1..]
                    .iter()
                    .position(|c| *c == '\'')
                    .ok_or(ShellError::Syntax)?;
                let text: String = chars[i + 1..i + 1 + close].iter().collect();
                b.quoted(&text);
                i += close + 1;
            }
            '"' => {
                b.started = true;
                i += 1;
                loop {
                    let Some(&q) = chars.get(i) else {
                        return Err(ShellError::Syntax);
                    };
                    match q {
                        '"' => break,
                        '\\' => {
                            let next = chars.get(i + 1).ok_or(ShellError::Syntax)?;
                            if !matches!(next, '$' | '`' | '"' | '\\' | '\n') {
                                b.push('\\');
                            }
                            b.push(*next);
                            i += 1;
                        }
                        '`' => {
                            let end =
                                substitution_end(&chars, i + 1, '`').ok_or(ShellError::Syntax)?;
                            b.unknown();
                            i = end;
                        }
                        '$' => match dollar(&chars, i)? {
                            Some((end, found, name)) => {
                                match resolve(found, &name) {
                                    Some(Var::Set(text)) => b.quoted(&text),
                                    Some(Var::Unset) => {}
                                    Some(Var::Unknown) | None => b.unknown(),
                                }
                                i = end - 1;
                            }
                            None => b.push('$'),
                        },
                        other => b.push(other),
                    }
                    i += 1;
                }
            }
            '`' => {
                let end = substitution_end(&chars, i + 1, '`').ok_or(ShellError::Syntax)?;
                b.unknown();
                i = end;
            }
            '$' => match dollar(&chars, i)? {
                Some((end, found, name)) => {
                    match resolve(found, &name) {
                        Some(Var::Set(text)) => b.split(&text),
                        Some(Var::Unset) => {}
                        Some(Var::Unknown) | None => b.unknown(),
                    }
                    i = end - 1;
                }
                None => b.push('$'),
            },
            other => b.push(other),
        }
        i += 1;
    }
    b.end();
    Ok(b.words)
}

/// What `strtoul(…, 10)` makes of a seconds word, cast to `int` as
/// swayidle does: `None` when swayidle refuses it.
fn seconds(word: &str) -> Option<i64> {
    let bytes = word.as_bytes();
    let mut i = 0;
    while i < bytes.len() && matches!(bytes[i], b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c) {
        i += 1;
    }
    let mut negative = false;
    if i < bytes.len() && matches!(bytes[i], b'+' | b'-') {
        negative = bytes[i] == b'-';
        i += 1;
    }
    let digits_start = i;
    let mut value: u64 = 0;
    let mut overflow = false;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        match value
            .checked_mul(10)
            .and_then(|v| v.checked_add(u64::from(bytes[i] - b'0')))
        {
            Some(v) => value = v,
            None => overflow = true,
        }
        i += 1;
    }
    if i == digits_start {
        // No digits: strtoul leaves the end pointer at the start.
        return word.is_empty().then_some(0);
    }
    if i != bytes.len() || overflow {
        return None;
    }
    let value = if negative {
        value.wrapping_neg()
    } else {
        value
    };
    Some(i64::from(value as u32 as i32))
}

/// Reads a file's bytes as swayidle does, line by line.
pub(super) fn parse(bytes: &[u8], env: &dyn Fn(&str) -> Var) -> Outcome {
    let mut judged = Vec::new();
    let mut idlehint = false;
    let mut rest = bytes;
    let mut number = 0u32;
    while !rest.is_empty() {
        let (raw, next) = match rest.iter().position(|b| *b == b'\n') {
            Some(at) => (&rest[..at], &rest[at + 1..]),
            None => (rest, &rest[rest.len()..]),
        };
        rest = next;
        number += 1;
        // C string handling stops at a NUL byte.
        let raw = raw.split(|b| *b == 0).next().unwrap_or_default();
        let raw = raw.strip_suffix(b"\r").unwrap_or(raw);
        if raw.is_empty() || raw[0] == b'#' {
            continue;
        }
        let line = String::from_utf8_lossy(raw).into_owned();
        let written: String = line.split(' ').next().unwrap_or_default().to_owned();
        let fatal = |why: Fatal, words: &[Word]| Outcome::Fatal {
            line: number,
            written: written.clone(),
            first_word: written
                .is_empty()
                .then(|| words.first().cloned().flatten().unwrap_or_default()),
            why,
        };
        let words = match words(&line, env) {
            Ok(words) => words,
            Err(error) => {
                let first = line.split_whitespace().next().map(str::to_owned);
                return Outcome::Fatal {
                    line: number,
                    written: written.clone(),
                    first_word: written.is_empty().then(|| first.unwrap_or_default()),
                    why: Fatal::Shell(error),
                };
            }
        };
        let Some(keyword) = Keyword::matching(&written) else {
            return fatal(Fatal::UnknownKeyword, &words);
        };
        match keyword {
            Keyword::Timeout => {
                if words.len() < 3 {
                    return fatal(Fatal::TooFewWords, &words);
                }
                let fires = match &words[1] {
                    Some(text) => match seconds(text) {
                        Some(s) => s > 0,
                        None => return fatal(Fatal::BadSeconds(text.clone()), &words),
                    },
                    None => true,
                };
                if fires {
                    judged.push(Judged {
                        line: number,
                        keyword,
                    });
                }
            }
            Keyword::BeforeSleep | Keyword::AfterResume | Keyword::Lock | Keyword::Unlock => {
                if words.len() < 2 {
                    return fatal(Fatal::MissingCommand, &words);
                }
                judged.push(Judged {
                    line: number,
                    keyword,
                });
            }
            Keyword::Idlehint => {
                if idlehint {
                    return fatal(Fatal::SecondIdlehint, &words);
                }
                if words.len() < 2 {
                    return fatal(Fatal::MissingNumber, &words);
                }
                if let Some(text) = &words[1] {
                    if seconds(text).is_none() {
                        return fatal(Fatal::BadSeconds(text.clone()), &words);
                    }
                }
                idlehint = true;
                judged.push(Judged {
                    line: number,
                    keyword,
                });
            }
        }
    }
    Outcome::Lines(judged)
}

/// The account a session runs as, for permission checks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Account {
    pub uid: u32,
    pub gids: Vec<u32>,
}

/// The passwd entry `name`, with its groups from `/etc/group`.
pub(crate) fn account(fs: &RootFs, name: &str) -> Result<Option<Account>, FsError> {
    let passwd = fs.read_to_string("/etc/passwd")?.unwrap_or_default();
    let Some((uid, gid)) = passwd.lines().find_map(|line| {
        let fields: Vec<&str> = line.split(':').collect();
        (fields.len() >= 7 && fields[0] == name)
            .then(|| Some((fields[2].parse().ok()?, fields[3].parse().ok()?)))
            .flatten()
    }) else {
        return Ok(None);
    };
    let mut gids = vec![gid];
    let group = fs.read_to_string("/etc/group")?.unwrap_or_default();
    for (_, gid, members) in groups(&group) {
        if members.split(',').any(|member| member == name) {
            gids.push(gid);
        }
    }
    Ok(Some(Account { uid, gids }))
}

pub(crate) fn groups(text: &str) -> impl Iterator<Item = (&str, u32, &str)> {
    text.lines().filter_map(|line| {
        let mut fields = line.split(':');
        let name = fields.next()?;
        fields.next()?;
        let gid = fields.next()?.parse().ok()?;
        Some((name, gid, fields.next()?))
    })
}

/// Whether the session user may read what `path` leads to (links
/// followed), by its permission bits and owner.
pub(super) fn readable(
    fs: &RootFs,
    path: &str,
    account: Option<&Account>,
) -> Result<bool, FsError> {
    let Some(real) = fs.canonical(path)? else {
        return Ok(false);
    };
    let real = real.to_string_lossy().into_owned();
    if fs.kind(&real)? == FileKind::Missing {
        return Ok(false);
    }
    let real_path = std::path::Path::new(&real);
    // The logical root has no entry in a parent: its stat alone counts.
    let entry = match (real_path.parent(), real_path.file_name()) {
        (Some(parent), Some(name)) => match fs.entries(parent) {
            Ok(entries) => entries.and_then(|e| e.into_iter().find(|e| *name == *e.name)),
            Err(FsError::Io { source, .. })
                if source.kind() == std::io::ErrorKind::PermissionDenied =>
            {
                None
            }
            Err(e) => return Err(e),
        },
        _ => None,
    };
    let (mode, uid, gid) = match entry {
        Some(e) => (e.mode, Some(e.uid), Some(e.gid)),
        None => match fs.stat(&real)? {
            Some(stat) => (stat.mode, None, None),
            None => return Ok(false),
        },
    };
    Ok(match account {
        Some(a) if a.uid == 0 => true,
        Some(a) if uid == Some(a.uid) => mode & 0o400 != 0,
        Some(a) if gid.is_some_and(|g| a.gids.contains(&g)) => mode & 0o040 != 0,
        Some(_) => mode & 0o004 != 0,
        None => mode & 0o444 != 0,
    })
}

/// Where a swayidle without `-C` looks for its file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Search {
    /// The candidates in order: `$XDG_CONFIG_HOME/swayidle/config` (or
    /// `~/.config/swayidle/config`), `~/.swayidle/config`,
    /// `/etc/swayidle/config`.
    pub candidates: Vec<String>,
}

/// The system file, which no fix moves.
pub(super) const SYSTEM_FILE: &str = "/etc/swayidle/config";

impl Search {
    /// The search order for a home and the scope's `XDG_CONFIG_HOME`;
    /// `None` when that value cannot be known. A relative value is taken
    /// from the home, the working directory of the user's services.
    pub fn new(home: &str, xdg: Var) -> Option<Search> {
        let config = match xdg {
            Var::Unset => join(home, ".config"),
            Var::Unknown => return None,
            Var::Set(value) => {
                // swayidle expands `$XDG_CONFIG_HOME/swayidle/config` and
                // keeps the first word.
                let first = value.split([' ', '\t', '\n']).next().unwrap_or_default();
                if first.starts_with('/') || first.is_empty() {
                    first.to_owned()
                } else {
                    join(home, first)
                }
            }
        };
        Some(Search {
            candidates: vec![
                format!("{}/swayidle/config", config.trim_end_matches('/')),
                join(home, ".swayidle/config"),
                SYSTEM_FILE.to_owned(),
            ],
        })
    }

    /// The first candidate the session user may read.
    pub fn file(&self, fs: &RootFs, account: Option<&Account>) -> Result<Option<String>, FsError> {
        for candidate in &self.candidates {
            if readable(fs, candidate, account)? {
                return Ok(Some(candidate.clone()));
            }
        }
        Ok(None)
    }

    /// The candidates in the home that are readable files: what the fix
    /// moves aside.
    pub fn home_files(
        &self,
        fs: &RootFs,
        home: &str,
        account: Option<&Account>,
    ) -> Result<Vec<String>, FsError> {
        let mut out = Vec::new();
        for candidate in &self.candidates {
            if in_home(home, candidate)
                && fs.kind(candidate)? == FileKind::File
                && readable(fs, candidate, account)?
                && !out.contains(candidate)
            {
                out.push(candidate.clone());
            }
        }
        Ok(out)
    }
}

/// Whether a path lies inside the home.
pub(super) fn in_home(home: &str, path: &str) -> bool {
    home != "/" && path.starts_with(&format!("{}/", home.trim_end_matches('/')))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(name: &str) -> Var {
        match name {
            "HOME" => Var::Set("/fixture/user".into()),
            "TWO" => Var::Set("a b".into()),
            "ODD" => Var::Unknown,
            _ => Var::Unset,
        }
    }

    fn outcome(text: &str) -> Outcome {
        parse(text.as_bytes(), &env)
    }

    fn fatal_at(text: &str) -> (u32, Fatal) {
        match outcome(text) {
            Outcome::Fatal { line, why, .. } => (line, why),
            other => panic!("not fatal: {other:?}"),
        }
    }

    fn lines(text: &str) -> Vec<(u32, Keyword)> {
        match outcome(text) {
            Outcome::Lines(lines) => lines.into_iter().map(|l| (l.line, l.keyword)).collect(),
            other => panic!("fatal: {other:?}"),
        }
    }

    #[test]
    fn word_splitting() {
        let w = |s: &str| words(s, &env).unwrap();
        let known = |v: Vec<Word>| v.into_iter().map(Option::unwrap).collect::<Vec<_>>();
        assert_eq!(
            known(w("timeout 600 \"echo a\" 'b c'")),
            ["timeout", "600", "echo a", "b c"]
        );
        assert_eq!(known(w("lock $UNSET")), ["lock"]);
        assert_eq!(known(w("lock \"$UNSET\"")), ["lock", ""]);
        assert_eq!(known(w("lock $TWO")), ["lock", "a", "b"]);
        assert_eq!(known(w("lock x$HOME/y")), ["lock", "x/fixture/user/y"]);
        assert_eq!(w("lock $(date)"), [Some("lock".into()), None]);
        assert_eq!(w("lock $ODD"), [Some("lock".into()), None]);
        assert_eq!(
            words("timeout 600 echo a | tee b", &env),
            Err(ShellError::IllegalCharacter('|'))
        );
        assert_eq!(words("timeout 600 \"x", &env), Err(ShellError::Syntax));
        assert_eq!(words("lock 'x", &env), Err(ShellError::Syntax));
        assert_eq!(words("lock $(x", &env), Err(ShellError::Syntax));
        assert_eq!(known(w("lock \"a|b\" 'c;d'")), ["lock", "a|b", "c;d"]);
    }

    #[test]
    fn seconds_follow_strtoul() {
        assert_eq!(seconds("600"), Some(600));
        assert_eq!(seconds("0"), Some(0));
        assert_eq!(seconds("-5"), Some(-5));
        assert_eq!(seconds("abc"), None);
        assert_eq!(seconds("60s"), None);
        assert_eq!(seconds("-"), None);
        assert_eq!(seconds(""), Some(0));
        assert_eq!(seconds("  +600"), Some(600));
        assert_eq!(seconds("18446744073709551616"), None);
        assert_eq!(seconds("4294967295"), Some(-1));
    }

    #[test]
    fn shell_expands_parameters_with_sh_quote_and_field_rules() {
        let env = |name: &str| match name {
            "FIELDS_2" => Var::Set(" abc\t\tdef\n ".into()),
            _ => env(name),
        };
        for (text, expected) in [
            (
                r#"lock x${FIELDS_2}y"#,
                vec![Some("lock"), Some("x"), Some("abc"), Some("def"), Some("y")],
            ),
            (
                r#"lock "${HOME}" "${ODD}" "${MISSING}" ${}"#,
                vec![Some("lock"), Some("/fixture/user"), None, Some(""), None],
            ),
            (
                r#"lock "$1$@$*" "$#" $$ $? $! $-"#,
                vec![Some("lock"), Some(""), Some("0"), None, None, None, None],
            ),
            (
                r#"lock \$ "\$" "a\q" "x\"y" "$/" $/"#,
                vec![
                    Some("lock"),
                    Some("$"),
                    Some("$"),
                    Some(r"a\q"),
                    Some("x\"y"),
                    Some("$/"),
                    Some("$/"),
                ],
            ),
        ] {
            assert_eq!(
                words(text, &env)
                    .unwrap()
                    .iter()
                    .map(Option::as_deref)
                    .collect::<Vec<_>>(),
                expected,
                "{text}"
            );
        }
    }

    #[test]
    fn shell_finds_the_end_of_substitutions_without_evaluating_them() {
        for text in [
            r#"lock $(echo ')' "\"\")" \) $(date)) tail"#,
            r#"lock "$(echo ")" '(')" tail"#,
            r#"lock `echo \`x` tail"#,
            r#"lock "`echo hi`" tail"#,
        ] {
            assert_eq!(
                words(text, &env),
                Ok(vec![Some("lock".into()), None, Some("tail".into())]),
                "{text}"
            );
        }
        for text in [
            r#"lock $(echo ')"#,
            r#"lock $(echo "x\)"#,
            r#"lock `echo x"#,
            r#"lock "`echo x"#,
            r#"lock "x\"#,
            r#"lock ${HOME"#,
            r#"lock x\"#,
        ] {
            assert_eq!(words(text, &env), Err(ShellError::Syntax), "{text}");
        }
    }

    #[test]
    fn unknown_seconds_are_kept_but_bad_idlehint_seconds_are_fatal() {
        assert_eq!(
            lines("timeout $(interval) 'systemctl suspend'\nidlehint ${ODD}\n"),
            [(1, Keyword::Timeout), (2, Keyword::Idlehint)]
        );
        assert_eq!(
            fatal_at("idlehint later\n"),
            (1, Fatal::BadSeconds("later".into()))
        );
    }

    #[test]
    fn fatal_lines() {
        assert_eq!(fatal_at("before-slep \"x\"\n"), (1, Fatal::UnknownKeyword));
        assert_eq!(fatal_at("Timeout 600 \"x\"\n"), (1, Fatal::UnknownKeyword));
        assert_eq!(fatal_at("timeout\t600 \"x\"\n"), (1, Fatal::UnknownKeyword));
        assert_eq!(
            fatal_at("timeout 600 echo a | tee b\n"),
            (1, Fatal::Shell(ShellError::IllegalCharacter('|')))
        );
        assert_eq!(
            fatal_at("timeout 600 \"x\n"),
            (1, Fatal::Shell(ShellError::Syntax))
        );
        assert_eq!(
            fatal_at("timeout abc \"x\"\n"),
            (1, Fatal::BadSeconds("abc".into()))
        );
        assert_eq!(fatal_at("timeout 600\n"), (1, Fatal::TooFewWords));
        assert_eq!(
            fatal_at("   # indented comment\n"),
            (1, Fatal::BadSeconds("indented".into()))
        );
        assert_eq!(fatal_at("lock\n"), (1, Fatal::MissingCommand));
        assert_eq!(fatal_at("idlehint\n"), (1, Fatal::MissingNumber));
        assert_eq!(
            fatal_at("idlehint 10\nidlehint 20\n"),
            (2, Fatal::SecondIdlehint)
        );
        assert_eq!(
            fatal_at("timeout 600 \"x\"\nbefore-slep y\nlock\n"),
            (2, Fatal::UnknownKeyword)
        );
        assert_eq!(fatal_at("timeouts 5 x\n"), (1, Fatal::UnknownKeyword));
        assert_eq!(fatal_at("lock $UNSET\n"), (1, Fatal::MissingCommand));
    }

    #[test]
    fn fatal_keeps_the_keyword_as_written() {
        match outcome("x\ntimeout\t600 \"x\"\n") {
            Outcome::Fatal { written, line, .. } => {
                assert_eq!(written, "x");
                assert_eq!(line, 1);
            }
            other => panic!("{other:?}"),
        }
        match outcome("   # c\n") {
            Outcome::Fatal {
                written,
                first_word,
                ..
            } => {
                assert_eq!(written, "");
                assert_eq!(first_word.as_deref(), Some("#"));
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn lines_that_count() {
        assert_eq!(lines("t 600 \"x\"\n"), [(1, Keyword::Timeout)]);
        assert_eq!(lines("lo \"swaylock -f\"\n"), [(1, Keyword::Lock)]);
        assert_eq!(lines("timeout 0 \"x\"\ntimeout -5 \"x\"\n"), []);
        assert_eq!(lines("timeout 600 \"x\" extra\n"), [(1, Keyword::Timeout)]);
        assert_eq!(lines("timeout 600 \"x\" resume\n"), [(1, Keyword::Timeout)]);
        assert_eq!(lines("# c\n\n#x\n"), []);
        assert_eq!(
            lines("timeout 600 \"x\"\r\nbefore-sleep \"y\"\r\n"),
            [(1, Keyword::Timeout), (2, Keyword::BeforeSleep)]
        );
        assert_eq!(lines("  timeout 600 \"x\"\n"), [(1, Keyword::Timeout)]);
        assert_eq!(
            lines("unlock u\nidlehint 300\nafter-resume r\n"),
            [
                (1, Keyword::Unlock),
                (2, Keyword::Idlehint),
                (3, Keyword::AfterResume)
            ]
        );
        assert_eq!(lines("timeout 600 x"), [(1, Keyword::Timeout)]);
        assert_eq!(lines("before-sleep \"\"\n"), [(1, Keyword::BeforeSleep)]);
    }

    #[test]
    fn search_order() {
        let s = Search::new("/home/user", Var::Unset).unwrap();
        assert_eq!(
            s.candidates,
            [
                "/home/user/.config/swayidle/config",
                "/home/user/.swayidle/config",
                "/etc/swayidle/config"
            ]
        );
        let s = Search::new("/home/user", Var::Set("/srv/cfg/".into())).unwrap();
        assert_eq!(s.candidates[0], "/srv/cfg/swayidle/config");
        let s = Search::new("/home/user", Var::Set("dots".into())).unwrap();
        assert_eq!(s.candidates[0], "/home/user/dots/swayidle/config");
        assert_eq!(Search::new("/home/user", Var::Unknown), None);
    }
}
