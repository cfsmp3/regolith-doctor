//! Apt source entries in both formats `sources.list(5)` describes.
//!
//! - One-line form, in `/etc/apt/sources.list` and `*.list` files:
//!   `deb [key=value ...] URI suite [component ...]`, with `#` starting a
//!   comment. Option names ignore case; values may be comma-separated lists.
//! - deb822 form, in `*.sources` files: stanzas of `Field: value` lines
//!   separated by blank lines, field names ignoring case, `#` comment lines
//!   anywhere, continuation lines starting with whitespace and ` .` standing
//!   for an empty line.
//!
//! Besides the live entries apt uses, the reader keeps commented-out
//! one-line entries (with the `# disabled on upgrade to <codename>` marker
//! that release upgrades write, when present) and reads the `*.save`,
//! `*.distUpgrade`, `*.migrate` and `*.disabled` copies upgrades leave
//! behind, so that checks can report what an upgrade switched off.

use crate::rootfs::{FsError, RootFs};

/// The main one-line sources file.
pub const SOURCES_LIST: &str = "/etc/apt/sources.list";
/// The directory of additional source files.
pub const SOURCES_DIR: &str = "/etc/apt/sources.list.d";

/// The two source file formats.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    /// `deb URI suite components` lines.
    OneLine,
    /// deb822 stanzas.
    Deb822,
}

/// A value with the 1-based line it came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Located<T> {
    /// The value.
    pub value: T,
    /// Its line.
    pub line: u32,
}

impl<T> Located<T> {
    /// A value found at a line.
    pub fn at(value: T, line: u32) -> Self {
        Located { value, line }
    }
}

/// The keys a `signed-by` option or `Signed-By` field names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignedBy {
    /// Keyring paths and key fingerprints, as written.
    List(Vec<String>),
    /// An ASCII-armoured key block written inline (deb822 only).
    Inline(String),
}

/// A `signed-by` option or `Signed-By` field: what it names, and its value
/// as written (one-line: the text after `=`; deb822: the field's lines
/// joined, trimmed), which is what apt compares between entries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignedByField {
    /// The keys named.
    pub keys: SignedBy,
    /// The value as written.
    pub written: String,
}

impl SignedByField {
    /// Whether the value names nothing, which apt treats like no
    /// `Signed-By` at all.
    pub fn is_empty(&self) -> bool {
        matches!(&self.keys, SignedBy::List(values) if values.is_empty())
    }
}

/// Options of an entry: one-line `[key=value]` options or the deb822 fields
/// that correspond to them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Options {
    /// `arch=` / `Architectures:`.
    pub arch: Option<Located<Vec<String>>>,
    /// `signed-by=` / `Signed-By:`.
    pub signed_by: Option<Located<SignedByField>>,
    /// `trusted=` / `Trusted:`.
    pub trusted: Option<Located<String>>,
    /// `allow-insecure=` / `Allow-Insecure:`.
    pub allow_insecure: Option<Located<String>>,
    /// `allow-weak=` / `Allow-Weak:`.
    pub allow_weak: Option<Located<String>>,
    /// One-line only: why apt rejects the entry as malformed, if it does.
    /// apt then reads no source at all.
    pub malformed: Option<Malformed>,
    /// One-line only: the name of every `key=value` option in the list, as
    /// written and in order, known to the doctor or not.
    pub keys: Vec<String>,
}

/// Why apt rejects a one-line entry's option list (the first problem in
/// it). The entry is still read as far as possible, so it can be reported.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Malformed {
    /// An option written with no value, such as `signed-by=`; its name as
    /// written. apt: `[option] no value`.
    NoValue(String),
    /// A word in the option list that is not `key=value`, such as
    /// `[trusted]`. apt: `[option] not assignment`.
    NotAssignment(String),
    /// The option list has no closing `]`.
    Unterminated,
}

impl std::fmt::Display for Malformed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Malformed::NoValue(key) => write!(f, "{key}= has no value"),
            Malformed::NotAssignment(word) => write!(f, "option `{word}` is not key=value"),
            Malformed::Unterminated => f.write_str("the option list has no closing `]`"),
        }
    }
}

/// Whether apt uses an entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    /// A live entry.
    Enabled,
    /// A deb822 stanza switched off with `Enabled:`; the line of that field.
    Disabled {
        /// Line of the `Enabled:` field.
        line: u32,
    },
    /// A one-line entry that is commented out.
    Commented {
        /// The codename from a `# disabled on upgrade to <codename>` marker.
        upgrade_marker: Option<String>,
    },
}

/// One source entry: a one-line entry or a deb822 stanza.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// The file it was read from, as a path inside the root.
    pub path: String,
    /// The file's format.
    pub format: Format,
    /// For one-line entries the entry's line; for stanzas the first field's.
    pub line: u32,
    /// `deb`, `deb-src`.
    pub types: Located<Vec<String>>,
    /// Repository URIs.
    pub uris: Located<Vec<String>>,
    /// Suites.
    pub suites: Located<Vec<String>>,
    /// Components, possibly none.
    pub components: Located<Vec<String>>,
    /// Options.
    pub options: Options,
    /// Live, disabled or commented out.
    pub state: State,
}

/// One `deb` URI and suite of an entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Combination<'a> {
    /// The entry it belongs to.
    pub entry: &'a Entry,
    /// The URI.
    pub uri: &'a str,
    /// The suite.
    pub suite: &'a str,
}

impl Entry {
    /// Every `deb` URI × suite combination the entry stands for (none when
    /// the entry has no `deb` type).
    pub fn deb_combinations(&self) -> impl Iterator<Item = Combination<'_>> {
        let has_deb = self.types.value.iter().any(|t| t == "deb");
        self.uris
            .value
            .iter()
            .filter(move |_| has_deb)
            .flat_map(move |uri| {
                self.suites.value.iter().map(move |suite| Combination {
                    entry: self,
                    uri,
                    suite,
                })
            })
    }

    /// Whether apt uses the entry.
    pub fn is_enabled(&self) -> bool {
        self.state == State::Enabled
    }
}

/// apt's spellings of false, as in `apt.conf(5)`.
pub fn is_false(value: &str) -> bool {
    ["false", "no", "off", "without", "disable", "0"]
        .iter()
        .any(|w| w.eq_ignore_ascii_case(value.trim()))
}

/// apt's spellings of true.
pub fn is_true(value: &str) -> bool {
    ["true", "yes", "on", "with", "enable", "1"]
        .iter()
        .any(|w| w.eq_ignore_ascii_case(value.trim()))
}

/// Whether a file name in an apt `.d` directory uses only the characters
/// apt accepts: letters, digits, `_`, `-` and `.`.
pub fn is_valid_file_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
}

/// Parses a one-line sources file, keeping commented-out entries.
pub fn parse_one_line(path: &str, text: &str) -> Vec<Entry> {
    let mut entries = Vec::new();
    for (index, raw) in text.lines().enumerate() {
        let line = u32::try_from(index + 1).unwrap_or(u32::MAX);
        let trimmed = raw.trim_start();
        let (body, state) = match trimmed.strip_prefix('#') {
            Some(rest) => {
                let rest = rest.trim_start_matches(|c: char| c == '#' || c.is_whitespace());
                let state = State::Commented {
                    upgrade_marker: upgrade_marker(rest),
                };
                (rest, state)
            }
            None => (trimmed, State::Enabled),
        };
        if let Some(entry) = parse_one_line_entry(path, line, body, state) {
            entries.push(entry);
        }
    }
    entries
}

/// The codename of a `# disabled on upgrade to <codename>` marker in the
/// text after an entry.
fn upgrade_marker(text: &str) -> Option<String> {
    const MARKER: &str = "disabled on upgrade to";
    let (_, comment) = text.split_once('#')?;
    comment.split('#').find_map(|part| {
        let rest = part.trim_start().strip_prefix(MARKER)?;
        if !rest.starts_with(char::is_whitespace) {
            return None;
        }
        rest.split_whitespace().next().map(str::to_owned)
    })
}

/// The non-empty items of a comma-separated option value.
fn comma_list(value: &str) -> Vec<String> {
    value
        .split(',')
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

fn parse_one_line_entry(path: &str, line: u32, text: &str, state: State) -> Option<Entry> {
    let text = text.split('#').next().unwrap_or_default().trim();
    let (kind, rest) = text.split_once(char::is_whitespace)?;
    if kind != "deb" && kind != "deb-src" {
        return None;
    }
    let rest = rest.trim_start();
    let mut options = Options::default();
    let (option_words, words): (Vec<&str>, Vec<&str>) = match rest.strip_prefix('[') {
        None => (Vec::new(), rest.split_whitespace().collect()),
        Some(after) => match after.split_once(']') {
            Some((inside, tail)) => (
                inside.split_whitespace().collect(),
                tail.split_whitespace().collect(),
            ),
            None => {
                // apt rejects the entry. Take the leading `key=value` words
                // as its options, so that it can still be reported.
                options.malformed = Some(Malformed::Unterminated);
                let mut options_and_rest: Vec<&str> = after.split_whitespace().collect();
                let count = options_and_rest
                    .iter()
                    .take_while(|w| w.contains('='))
                    .count();
                let rest = options_and_rest.split_off(count);
                (options_and_rest, rest)
            }
        },
    };
    for word in option_words {
        let Some((key, value)) = word.split_once('=') else {
            options
                .malformed
                .get_or_insert_with(|| Malformed::NotAssignment(word.to_owned()));
            continue;
        };
        if value.is_empty() {
            options
                .malformed
                .get_or_insert_with(|| Malformed::NoValue(key.to_owned()));
        }
        options.keys.push(key.to_owned());
        match key.to_ascii_lowercase().as_str() {
            "arch" => options.arch = Some(Located::at(comma_list(value), line)),
            "signed-by" => {
                let field = SignedByField {
                    keys: SignedBy::List(comma_list(value)),
                    written: value.to_owned(),
                };
                options.signed_by = Some(Located::at(field, line));
            }
            "trusted" => options.trusted = Some(Located::at(value.to_owned(), line)),
            "allow-insecure" => {
                options.allow_insecure = Some(Located::at(value.to_owned(), line));
            }
            "allow-weak" => options.allow_weak = Some(Located::at(value.to_owned(), line)),
            _ => {}
        }
    }
    let mut words = words.into_iter();
    let uri = words.next()?;
    let suite = words.next()?;
    let components: Vec<String> = words.map(str::to_owned).collect();
    if components.is_empty() && !suite.ends_with('/') {
        // apt rejects this entry ("Malformed entry, no component").
        return None;
    }
    let at = |value: Vec<String>| Located { value, line };
    Some(Entry {
        path: path.to_owned(),
        format: Format::OneLine,
        line,
        types: at(vec![kind.to_owned()]),
        uris: at(vec![uri.to_owned()]),
        suites: at(vec![suite.to_owned()]),
        components: at(components),
        options,
        state,
    })
}

/// One deb822 field: lower-cased name, value lines and the line it starts.
struct Field {
    name: String,
    lines: Vec<String>,
    line: u32,
}

impl Field {
    fn words(&self) -> Vec<String> {
        self.lines
            .iter()
            .flat_map(|l| l.split_whitespace())
            .map(str::to_owned)
            .collect()
    }

    fn text(&self) -> String {
        self.lines.join("\n").trim().to_owned()
    }
}

/// Parses a deb822 sources file. Stanzas without `Types`, `URIs` or
/// `Suites` are left out, as apt rejects them.
pub fn parse_deb822(path: &str, text: &str) -> Vec<Entry> {
    let mut entries = Vec::new();
    let mut stanza: Vec<Field> = Vec::new();
    for (index, raw) in text.lines().enumerate() {
        let line = u32::try_from(index + 1).unwrap_or(u32::MAX);
        if raw.starts_with('#') {
            continue;
        }
        if raw.trim().is_empty() {
            entries.extend(stanza_entry(path, std::mem::take(&mut stanza)));
            continue;
        }
        if raw.starts_with([' ', '\t']) {
            if let Some(field) = stanza.last_mut() {
                let content = raw.trim();
                field.lines.push(if content == "." {
                    String::new()
                } else {
                    content.to_owned()
                });
            }
            continue;
        }
        let Some((name, value)) = raw.split_once(':') else {
            continue;
        };
        stanza.push(Field {
            name: name.trim().to_ascii_lowercase(),
            lines: vec![value.trim().to_owned()],
            line,
        });
    }
    entries.extend(stanza_entry(path, stanza));
    entries
}

fn stanza_entry(path: &str, fields: Vec<Field>) -> Option<Entry> {
    let first_line = fields.first()?.line;
    // The first occurrence of a field counts.
    let get = |name: &str| fields.iter().find(|f| f.name == name);
    let words = |name: &str| -> Option<Located<Vec<String>>> {
        get(name).map(|f| Located {
            value: f.words(),
            line: f.line,
        })
    };
    let text = |name: &str| -> Option<Located<String>> {
        get(name).map(|f| Located {
            value: f.text(),
            line: f.line,
        })
    };
    let types = words("types").filter(|t| !t.value.is_empty())?;
    let uris = words("uris").filter(|t| !t.value.is_empty())?;
    let suites = words("suites").filter(|t| !t.value.is_empty())?;
    let components = words("components").unwrap_or(Located {
        value: Vec::new(),
        line: first_line,
    });
    let signed_by = get("signed-by").map(|f| {
        let written = f.text();
        let keys = if written.contains("-----BEGIN PGP") {
            SignedBy::Inline(written.clone())
        } else {
            SignedBy::List(
                written
                    .split(|c: char| c == ',' || c.is_whitespace())
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .collect(),
            )
        };
        Located {
            value: SignedByField { keys, written },
            line: f.line,
        }
    });
    let options = Options {
        arch: words("architectures"),
        signed_by,
        trusted: text("trusted"),
        allow_insecure: text("allow-insecure"),
        allow_weak: text("allow-weak"),
        malformed: None,
        keys: Vec::new(),
    };
    let state = match text("enabled") {
        Some(enabled) if is_false(&enabled.value) => State::Disabled { line: enabled.line },
        _ => State::Enabled,
    };
    Some(Entry {
        path: path.to_owned(),
        format: Format::Deb822,
        line: first_line,
        types,
        uris,
        suites,
        components,
        options,
        state,
    })
}

/// Parses a sources file in the given format.
pub fn parse(path: &str, format: Format, text: &str) -> Vec<Entry> {
    match format {
        Format::OneLine => parse_one_line(path, text),
        Format::Deb822 => parse_deb822(path, text),
    }
}

/// The live source files apt reads, in order: `/etc/apt/sources.list`,
/// then the `*.list` and `*.sources` files of `/etc/apt/sources.list.d`
/// whose names apt accepts, sorted by name.
pub fn live_files(fs: &RootFs) -> Result<Vec<(String, Format)>, FsError> {
    let mut files = vec![(SOURCES_LIST.to_owned(), Format::OneLine)];
    for name in fs.read_dir(SOURCES_DIR)? {
        if !is_valid_file_name(&name) {
            continue;
        }
        if let Some(format) = format_of(&name) {
            files.push((format!("{SOURCES_DIR}/{name}"), format));
        }
    }
    Ok(files)
}

/// The copies release upgrades leave: `sources.list` with one of the
/// [`COPY_SUFFIXES`], and `*.list` or `*.sources` files with one of them in
/// `/etc/apt/sources.list.d`.
pub fn copy_files(fs: &RootFs) -> Result<Vec<(String, Format)>, FsError> {
    let mut files = Vec::new();
    for suffix in COPY_SUFFIXES {
        files.push((format!("{SOURCES_LIST}{suffix}"), Format::OneLine));
    }
    for name in fs.read_dir(SOURCES_DIR)? {
        if !is_valid_file_name(&name) {
            continue;
        }
        let format = COPY_SUFFIXES
            .iter()
            .find_map(|suffix| name.strip_suffix(suffix))
            .and_then(format_of);
        if let Some(format) = format {
            files.push((format!("{SOURCES_DIR}/{name}"), format));
        }
    }
    Ok(files)
}

/// Suffixes of the copies upgrades leave: backups (`.save`,
/// `.distUpgrade`, and `.migrate` from the deb822 migration) and the
/// `.disabled` file the Ubuntu upgrader writes in place of a list it
/// could not migrate.
pub const COPY_SUFFIXES: [&str; 4] = [".save", ".distUpgrade", ".migrate", DISABLED_SUFFIX];

/// Suffix of the copy an upgrade leaves when it renames a live list aside;
/// its commented-out entries were switched off by that upgrade.
pub const DISABLED_SUFFIX: &str = ".disabled";

/// Whether a copy's path is a `*.disabled` copy.
pub fn is_disabled_copy(path: &str) -> bool {
    path.ends_with(DISABLED_SUFFIX)
}

fn format_of(name: &str) -> Option<Format> {
    if name.ends_with(".list") {
        Some(Format::OneLine)
    } else if name.ends_with(".sources") {
        Some(Format::Deb822)
    } else {
        None
    }
}

/// Reads and parses the given files; absent ones and ones that are not
/// regular files are skipped.
pub fn read_files(fs: &RootFs, files: &[(String, Format)]) -> Result<Vec<Entry>, FsError> {
    let mut entries = Vec::new();
    for (path, format) in files {
        if let Some(text) = fs.read_to_string(path)? {
            entries.extend(parse(path, *format, &text));
        }
    }
    Ok(entries)
}

/// Every entry of the live source files, including commented-out and
/// disabled ones.
pub fn read_live(fs: &RootFs) -> Result<Vec<Entry>, FsError> {
    read_files(fs, &live_files(fs)?)
}

/// Every entry of the upgrade copies.
pub fn read_copies(fs: &RootFs) -> Result<Vec<Entry>, FsError> {
    read_files(fs, &copy_files(fs)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempTree;

    #[test]
    fn one_line_entries_with_options_and_comments() {
        let text = "\
# a comment
deb [arch=amd64,arm64 Signed-By=/usr/share/keyrings/r.gpg TRUSTED=yes] https://archive.regolith-desktop.com/ubuntu/stable noble v3.5 # tail
deb-src http://example.org/ubuntu noble main
deb http://example.org/ubuntu
deb http://example.org/ubuntu noble
deb http://example.org/flat ./
garbage line
";
        let entries = parse_one_line("/etc/apt/sources.list", text);
        assert_eq!(entries.len(), 3);
        let first = &entries[0];
        assert_eq!(first.line, 2);
        assert_eq!(first.types.value, ["deb"]);
        assert_eq!(first.suites.value, ["noble"]);
        assert_eq!(first.components.value, ["v3.5"]);
        assert_eq!(
            first.options.arch.as_ref().unwrap().value,
            ["amd64", "arm64"]
        );
        let signed_by = &first.options.signed_by.as_ref().unwrap().value;
        assert_eq!(
            signed_by.keys,
            SignedBy::List(vec!["/usr/share/keyrings/r.gpg".into()])
        );
        assert_eq!(signed_by.written, "/usr/share/keyrings/r.gpg");
        assert_eq!(first.options.trusted.as_ref().unwrap().value, "yes");
        assert_eq!(entries[1].types.value, ["deb-src"]);
        assert_eq!(entries[1].deb_combinations().count(), 0);
        assert_eq!(entries[2].suites.value, ["./"]);
    }

    #[test]
    fn commented_entries_keep_the_upgrade_marker() {
        let text = "\
# deb https://archive.regolith-desktop.com/ubuntu/stable jammy v3.2 # disabled on upgrade to noble
#deb https://archive.regolith-desktop.com/ubuntu/stable jammy v3.2
## just a note
";
        let entries = parse_one_line("/x.list", text);
        assert_eq!(entries.len(), 2);
        assert_eq!(
            entries[0].state,
            State::Commented {
                upgrade_marker: Some("noble".into())
            }
        );
        assert_eq!(entries[0].line, 1);
        assert_eq!(
            entries[1].state,
            State::Commented {
                upgrade_marker: None
            }
        );
    }

    #[test]
    fn deb822_stanzas_with_lists_comments_and_inline_keys() {
        let text = "\
# leading comment
types: deb deb-src
URIs: https://a.example/ https://b.example/
# comment inside
Suites: noble
 noble-updates
Components: main
Architectures: amd64
Enabled: no

Types: deb
URIs: https://archive.regolith-desktop.com/ubuntu/stable
Suites: noble
Components: v3.5
Signed-By:
 -----BEGIN PGP PUBLIC KEY BLOCK-----
 .
 mQ==
 -----END PGP PUBLIC KEY BLOCK-----
Allow-Weak: yes

Types: deb
Suites: noble
";
        let entries = parse_deb822("/etc/apt/sources.list.d/x.sources", text);
        assert_eq!(entries.len(), 2);
        let first = &entries[0];
        assert_eq!(first.line, 2);
        assert_eq!(first.uris.line, 3);
        assert_eq!(first.suites.line, 5);
        assert_eq!(first.suites.value, ["noble", "noble-updates"]);
        assert_eq!(first.state, State::Disabled { line: 9 });
        assert_eq!(first.options.arch.as_ref().unwrap().line, 8);
        assert_eq!(first.deb_combinations().count(), 4);
        let second = &entries[1];
        assert!(second.is_enabled());
        let signed_by = second.options.signed_by.as_ref().unwrap();
        assert_eq!(signed_by.line, 15);
        assert_eq!(
            signed_by.value.keys,
            SignedBy::Inline(
                "-----BEGIN PGP PUBLIC KEY BLOCK-----\n\nmQ==\n-----END PGP PUBLIC KEY BLOCK-----"
                    .into()
            )
        );
        assert_eq!(second.options.allow_weak.as_ref().unwrap().line, 20);
    }

    #[test]
    fn one_line_options_apt_reads_and_one_it_does_not_know() {
        let entries = parse_one_line(
            "/x.list",
            "deb [allow-insecure=yes allow-weak=no pdiffs=no] http://x noble main\n",
        );
        let options = &entries[0].options;
        assert_eq!(options.allow_insecure.as_ref().unwrap().value, "yes");
        assert_eq!(options.allow_weak.as_ref().unwrap().value, "no");
        assert_eq!(options.keys, ["allow-insecure", "allow-weak", "pdiffs"]);
    }

    #[test]
    fn what_apt_would_not_read_as_an_entry_or_a_field() {
        // An entry without a component; a marker not followed by a
        // codename's blank.
        assert!(parse_one_line("/x.list", "deb http://x noble\n").is_empty());
        let marked = parse_one_line(
            "/x.list",
            "# deb http://x noble main # disabled on upgrade tonight\n",
        );
        assert_eq!(marked.len(), 1);
        assert_eq!(
            marked[0].state,
            State::Commented {
                upgrade_marker: None
            }
        );
        // In deb822, a continuation before any field and a line without a
        // colon are passed over.
        let entries = parse_deb822(
            "/y.sources",
            " stray\nnot a field\nTypes: deb\nURIs: http://x/\nSuites: s\nComponents: c\n",
        );
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].suites.value, ["s"]);
    }

    #[test]
    fn deb822_signed_by_lists_paths_and_fingerprints() {
        let text = "Types: deb\nURIs: http://x/\nSuites: s\nComponents: c\nSigned-By: /a.gpg,\n C91ECAB862037F9474087DBC7107DED133505B88!\n";
        let entries = parse_deb822("/y.sources", text);
        let signed_by = &entries[0].options.signed_by.as_ref().unwrap().value;
        assert_eq!(
            signed_by.keys,
            SignedBy::List(vec![
                "/a.gpg".into(),
                "C91ECAB862037F9474087DBC7107DED133505B88!".into()
            ])
        );
        assert_eq!(
            signed_by.written,
            "/a.gpg,\nC91ECAB862037F9474087DBC7107DED133505B88!"
        );
        let empty = parse_one_line("/z.list", "deb [signed-by=] http://x/ s c\n");
        assert!(
            empty[0]
                .options
                .signed_by
                .as_ref()
                .unwrap()
                .value
                .is_empty()
        );
        assert_eq!(
            empty[0].options.malformed,
            Some(Malformed::NoValue("signed-by".into()))
        );
    }

    #[test]
    fn malformed_one_line_options_are_recorded() {
        let entries = parse_one_line(
            "/z.list",
            "deb [arch=amd64 Arch= signed-by=] http://x/ s c\n\
             deb [arch=amd64 trusted] http://x/ s c\n\
             deb [arch=amd64 signed-by=/k.gpg http://x/ s c\n\
             deb [ arch=amd64 ] http://x/ s c\n",
        );
        assert_eq!(entries.len(), 4);
        assert_eq!(
            entries[0].options.malformed,
            Some(Malformed::NoValue("Arch".into()))
        );
        assert_eq!(
            entries[0].options.malformed.as_ref().unwrap().to_string(),
            "Arch= has no value"
        );
        assert_eq!(
            entries[1].options.malformed,
            Some(Malformed::NotAssignment("trusted".into()))
        );
        // Without the closing bracket the entry is still read, so it can be
        // reported.
        assert_eq!(entries[2].options.malformed, Some(Malformed::Unterminated));
        assert_eq!(entries[2].uris.value, ["http://x/"]);
        assert_eq!(entries[2].suites.value, ["s"]);
        assert!(entries[2].options.signed_by.is_some());
        assert_eq!(entries[3].options.malformed, None);
        let stanza = parse_deb822(
            "/y.sources",
            "Types: deb\nURIs: http://x/\nSuites: s\nComponents: c\nSigned-By:\n",
        );
        assert_eq!(stanza[0].options.malformed, None);
        assert!(
            stanza[0]
                .options
                .signed_by
                .as_ref()
                .unwrap()
                .value
                .is_empty()
        );
    }

    #[test]
    fn file_lists_follow_apt_naming_rules() {
        let tree = TempTree::new();
        for name in [
            "b.sources",
            "a.list",
            "bad name.list",
            "c.list~",
            "d.list.save",
            "e.sources.distUpgrade",
            "regolith.list.disabled",
            "regolith.list.migrate",
            "f.save",
            "g.txt",
        ] {
            tree.file(&format!("etc/apt/sources.list.d/{name}"), "");
        }
        let fs = RootFs::new(tree.path("")).unwrap();
        let live: Vec<String> = live_files(&fs).unwrap().into_iter().map(|f| f.0).collect();
        assert_eq!(
            live,
            [
                "/etc/apt/sources.list",
                "/etc/apt/sources.list.d/a.list",
                "/etc/apt/sources.list.d/b.sources"
            ]
        );
        let copies = copy_files(&fs).unwrap();
        let names: Vec<(&str, Format)> = copies.iter().map(|(p, f)| (p.as_str(), *f)).collect();
        assert_eq!(
            names,
            [
                ("/etc/apt/sources.list.save", Format::OneLine),
                ("/etc/apt/sources.list.distUpgrade", Format::OneLine),
                ("/etc/apt/sources.list.migrate", Format::OneLine),
                ("/etc/apt/sources.list.disabled", Format::OneLine),
                ("/etc/apt/sources.list.d/d.list.save", Format::OneLine),
                (
                    "/etc/apt/sources.list.d/e.sources.distUpgrade",
                    Format::Deb822
                ),
                (
                    "/etc/apt/sources.list.d/regolith.list.disabled",
                    Format::OneLine
                ),
                (
                    "/etc/apt/sources.list.d/regolith.list.migrate",
                    Format::OneLine
                ),
            ]
        );
        assert!(is_disabled_copy(
            "/etc/apt/sources.list.d/regolith.list.disabled"
        ));
        assert!(!is_disabled_copy(
            "/etc/apt/sources.list.d/regolith.list.save"
        ));
    }

    #[test]
    fn booleans_use_apt_spellings() {
        for word in ["no", "FALSE", "Off", "without", "disable", "0"] {
            assert!(is_false(word), "{word}");
        }
        for word in ["yes", "True", "ON", "with", "enable", "1"] {
            assert!(is_true(word), "{word}");
        }
        assert!(!is_false("nope") && !is_true("nope"));
    }
}
