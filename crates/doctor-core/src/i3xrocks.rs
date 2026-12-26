//! The configuration folders of i3xrocks, the X11 bar, read the way
//! i3xrocks 1.3.7 reads them.
//!
//! - **Folders.** `i3xrocks -u USER -d SHIPPED` reads the user folder; when
//!   it is missing (or cannot be listed) or a file in it fails, the shipped
//!   folder is read after the blocks gathered so far. When that fails too,
//!   the bar shows an error entry in front of the blocks it has.
//! - **Entries.** Every entry but `.` and `..` is read, in the byte order of
//!   the names. A directory, a dangling link, a socket or a device other
//!   than `/dev/null` fails (`not-a-file`), as does a file that cannot be
//!   read (`unreadable`). A FIFO, a link to `/dev/null` and an empty file
//!   load with no blocks.
//! - **Lines.** A line is read up to its newline; one of 8192 bytes or more
//!   without its newline fails the file (`line-too-long`). A last line
//!   without a newline is dropped, unless it is that long. A NUL byte ends
//!   the line's text. Nothing is trimmed: an empty line or one starting
//!   with `#` is skipped; `[name]` must end at the `]` (`syntax` without
//!   it, `trailing-characters` after it); a line starting with an ASCII
//!   letter or `_` must hold `=` (`missing-equals`), the key running up to
//!   the first `=` and the value after it; any other line fails (`syntax`).
//! - **Blocks.** Properties ahead of a file's first section are global;
//!   globals carry over between the files of one folder, not to the next
//!   folder. A section starts a block with the globals defined so far, then
//!   `name` set to the section name, then its own properties (a later
//!   definition of a key replaces an earlier one). A block ends at the next
//!   section or the end of its file; a file that fails loses the block in
//!   progress and keeps the blocks before it, and the folder's remaining
//!   files are not read.

use std::collections::BTreeMap;
use std::os::unix::fs::FileTypeExt;
use std::path::Path;

use crate::rootfs::{FileKind, FsError, RootFs};

/// i3xrocks's line buffer: a line must fit with its newline.
pub const LINE_BUFFER: usize = 8192;

/// The text i3xrocks shows when it cannot load any configuration.
pub const FATAL_TEXT: &str = "Oops! Failed to load configuration.";

/// Why a file fails.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum FailReason {
    /// A `[` line without `]`, or a line starting with neither `[`, `#`, a
    /// letter nor `_`.
    Syntax,
    /// Characters after a section header's `]`.
    TrailingCharacters,
    /// A key line without `=`.
    MissingEquals,
    /// A line of 8192 bytes or more.
    LineTooLong,
    /// A directory, a dangling link, a socket or a device.
    NotAFile,
    /// The file cannot be read.
    Unreadable,
}

impl FailReason {
    /// The reason's word.
    pub fn as_str(self) -> &'static str {
        match self {
            FailReason::Syntax => "syntax",
            FailReason::TrailingCharacters => "trailing-characters",
            FailReason::MissingEquals => "missing-equals",
            FailReason::LineTooLong => "line-too-long",
            FailReason::NotAFile => "not-a-file",
            FailReason::Unreadable => "unreadable",
        }
    }
}

/// A file's failure: the line (none for a file that cannot be read at all)
/// and the reason.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Failure {
    /// The line, counted from 1.
    pub line: Option<u32>,
    /// Why.
    pub reason: FailReason,
}

/// What happened to one entry of a folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// It was read without error.
    Loaded,
    /// It failed.
    Failed(Failure),
    /// It was never read.
    NotRead,
}

/// One entry of a folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// The entry, as a path inside the root (the folder as configured, then
    /// the name).
    pub path: String,
    /// The name.
    pub name: String,
    /// Whether it is in the user folder.
    pub user: bool,
    /// What happened to it.
    pub outcome: Outcome,
    /// Its last line, lost for want of a newline.
    pub dropped: Option<u32>,
    /// Its line count, the dropped line included.
    pub lines: u32,
}

/// A block of the bar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    /// The section name.
    pub name: String,
    /// The file.
    pub path: String,
    /// The section header's line.
    pub line: u32,
    /// Whether the file is in the user folder.
    pub user: bool,
    /// Its properties, globals folded in, `name` included.
    pub properties: BTreeMap<String, String>,
    /// Where each property is defined: the file and line (the section
    /// header for `name`).
    pub origins: BTreeMap<String, (String, u32)>,
}

impl Block {
    /// A property.
    pub fn get(&self, key: &str) -> Option<&str> {
        self.properties.get(key).map(String::as_str)
    }

    /// Where a property is defined.
    pub fn origin(&self, key: &str) -> Option<(&str, u32)> {
        self.origins
            .get(key)
            .map(|(path, line)| (path.as_str(), *line))
    }
}

/// A global property: key, value, file and line.
type Global = (String, String, String, u32);

/// A property set outside any section, as i3xrocks read it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GlobalDef {
    /// The key.
    pub key: String,
    /// The value.
    pub value: String,
    /// The file.
    pub path: String,
    /// The line.
    pub line: u32,
    /// Whether the file is in the user folder.
    pub user: bool,
}

/// What i3xrocks loads from its two folders.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bar {
    /// The user folder, as configured (`~/` expanded).
    pub user_dir: String,
    /// The shipped folder.
    pub package_dir: String,
    /// Whether the user folder exists as a directory i3xrocks can list.
    pub user_dir_exists: bool,
    /// Whether the shipped folder exists as a directory.
    pub package_dir_exists: bool,
    /// The folders read, in order.
    pub read: Vec<String>,
    /// Every entry of both folders, user folder first.
    pub files: Vec<Entry>,
    /// The blocks, in bar order.
    pub blocks: Vec<Block>,
    /// Every property set outside a section, in the order read (each
    /// folder's globals apply to the blocks after them in that folder).
    pub globals: Vec<GlobalDef>,
    /// Whether the bar shows the fatal error entry in front.
    pub fatal: bool,
}

impl Bar {
    fn new(user_dir: &str, package_dir: &str) -> Self {
        Self {
            user_dir: user_dir.to_owned(),
            package_dir: package_dir.to_owned(),
            user_dir_exists: false,
            package_dir_exists: false,
            read: Vec::new(),
            files: Vec::new(),
            blocks: Vec::new(),
            globals: Vec::new(),
            fatal: false,
        }
    }

    /// Reads the folders with the either/or loader.
    pub fn load(fs: &RootFs, user_dir: &str, package_dir: &str) -> Result<Bar, FsError> {
        let mut bar = Self::new(user_dir, package_dir);
        let user = list(fs, user_dir)?;
        let package = list(fs, package_dir)?;
        bar.user_dir_exists = user.is_some();
        bar.package_dir_exists = package.is_some();
        let mut ok = false;
        if let Some(names) = &user {
            bar.read.push(user_dir.to_owned());
            ok = bar.folder(fs, user_dir, names, true)?;
        }
        if !ok {
            match &package {
                Some(names) => {
                    bar.read.push(package_dir.to_owned());
                    ok = bar.folder(fs, package_dir, names, false)?;
                }
                None => ok = false,
            }
            bar.fatal = !ok;
        }
        if let (Some(names), false) = (&package, bar.read.iter().any(|r| r == package_dir)) {
            for name in names {
                bar.files.push(Entry {
                    path: join(package_dir, name),
                    name: name.clone(),
                    user: false,
                    outcome: Outcome::NotRead,
                    dropped: None,
                    lines: 0,
                });
            }
        }
        Ok(bar)
    }

    /// Reads both folders as a single ordered stream, with user entries
    /// taking precedence at equal names.
    pub fn load_layered(fs: &RootFs, user_dir: &str, package_dir: &str) -> Self {
        let mut bar = Self::new(user_dir, package_dir);
        let mut entries = BTreeMap::new();
        for (dir, user) in [(package_dir, false), (user_dir, true)] {
            if let Ok(Some(names)) = list(fs, dir) {
                bar.read.push(dir.to_owned());
                if user {
                    bar.user_dir_exists = true;
                } else {
                    bar.package_dir_exists = true;
                }
                entries.extend(names.into_iter().map(|name| (name, (dir, user))));
            }
        }
        bar.fatal = bar.read.is_empty();
        let mut globals = Vec::new();
        for (name, (dir, user)) in entries {
            let path = join(dir, &name);
            let entry = match read_entry(fs, &path) {
                Ok(Content::Bytes(bytes)) => {
                    bar.parse(&path, &name, user, &bytes, &mut globals, true)
                }
                outcome => Entry {
                    path,
                    name,
                    user,
                    outcome: Outcome::Failed(Failure {
                        line: None,
                        reason: match outcome {
                            Ok(Content::Failed(reason)) => reason,
                            _ => FailReason::Unreadable,
                        },
                    }),
                    dropped: None,
                    lines: 0,
                },
            };
            bar.files.push(entry);
        }
        bar.overlay();
        bar
    }

    fn overlay(&mut self) {
        let mut matched = BTreeMap::<_, Vec<_>>::new();
        for (position, block) in self
            .blocks
            .iter()
            .enumerate()
            .filter(|(_, block)| !block.user)
        {
            matched.entry(block_key(block)).or_default().push(position);
        }
        let mut blocks: Vec<_> = std::mem::take(&mut self.blocks)
            .into_iter()
            .map(Some)
            .collect();
        for position in 0..blocks.len() {
            let Some(user) = blocks[position].as_ref().filter(|block| block.user) else {
                continue;
            };
            let Some(shipped) = matched.remove(&block_key(user)) else {
                continue;
            };
            let mut base = None;
            for index in shipped {
                base = blocks[index].take();
            }
            if let (Some(base), Some(user)) = (base, &mut blocks[position]) {
                for (key, value) in base.properties {
                    let own = user
                        .origins
                        .get(&key)
                        .is_some_and(|(path, line)| path == &user.path && *line >= user.line);
                    if !own {
                        user.properties.insert(key.clone(), value);
                        user.origins.insert(key.clone(), base.origins[&key].clone());
                    }
                }
                user.properties.retain(|key, _| {
                    base.origins.contains_key(key)
                        || user
                            .origins
                            .get(key)
                            .is_some_and(|(path, line)| path == &user.path && *line >= user.line)
                });
                user.origins
                    .retain(|key, _| user.properties.contains_key(key));
            }
        }
        self.blocks = blocks.into_iter().flatten().collect();
    }

    /// Reads one folder; whether every file loaded.
    fn folder(
        &mut self,
        fs: &RootFs,
        dir: &str,
        names: &[String],
        user: bool,
    ) -> Result<bool, FsError> {
        let mut globals: Vec<Global> = Vec::new();
        let mut failed = false;
        for name in names {
            let path = join(dir, name);
            if failed {
                self.files.push(Entry {
                    path,
                    name: name.clone(),
                    user,
                    outcome: Outcome::NotRead,
                    dropped: None,
                    lines: 0,
                });
                continue;
            }
            let entry = match read_entry(fs, &path)? {
                Content::Bytes(bytes) => self.parse(&path, name, user, &bytes, &mut globals, false),
                Content::Failed(reason) => Entry {
                    path,
                    name: name.clone(),
                    user,
                    outcome: Outcome::Failed(Failure { line: None, reason }),
                    dropped: None,
                    lines: 0,
                },
            };
            failed = matches!(entry.outcome, Outcome::Failed(_));
            self.files.push(entry);
        }
        Ok(!failed)
    }

    /// Parses one file, adding its blocks.
    fn parse(
        &mut self,
        path: &str,
        name: &str,
        user: bool,
        bytes: &[u8],
        globals: &mut Vec<Global>,
        layered: bool,
    ) -> Entry {
        let mut entry = Entry {
            path: path.to_owned(),
            name: name.to_owned(),
            user,
            outcome: Outcome::Loaded,
            dropped: None,
            lines: 0,
        };
        let mut current: Option<Block> = None;
        let mut orphan = false;
        let mut rest = bytes;
        let mut number = 0u32;
        while !rest.is_empty() {
            number += 1;
            entry.lines = number;
            let (line, complete) = match rest.iter().position(|&b| b == b'\n') {
                Some(end) => {
                    let line = &rest[..end];
                    rest = &rest[end + 1..];
                    (line, true)
                }
                None => {
                    let line = rest;
                    rest = &[];
                    (line, false)
                }
            };
            let limit = if layered {
                16 * 1024 * 1024
            } else {
                LINE_BUFFER
            };
            if line.len() >= limit {
                entry.outcome = if layered {
                    Outcome::Failed(Failure {
                        line: None,
                        reason: FailReason::Unreadable,
                    })
                } else {
                    fail(number, FailReason::LineTooLong)
                };
                return entry;
            }
            if !complete {
                entry.dropped = Some(number);
                break;
            }
            let text = match line.iter().position(|&b| b == 0) {
                Some(nul) => &line[..nul],
                None => line,
            };
            match parse_line(text) {
                Line::Skip => {}
                Line::Section(section) => {
                    orphan = false;
                    if let Some(block) = current.take() {
                        self.blocks.push(block);
                    }
                    let mut block = Block {
                        name: section.clone(),
                        path: path.to_owned(),
                        line: number,
                        user,
                        properties: BTreeMap::new(),
                        origins: BTreeMap::new(),
                    };
                    for (key, value, file, line) in globals.iter() {
                        block.properties.insert(key.clone(), value.clone());
                        block.origins.insert(key.clone(), (file.clone(), *line));
                    }
                    block.properties.insert("name".to_owned(), section);
                    block
                        .origins
                        .insert("name".to_owned(), (path.to_owned(), number));
                    current = Some(block);
                }
                Line::Property(key, value) if !orphan => match &mut current {
                    Some(block) => {
                        block.origins.insert(key.clone(), (path.to_owned(), number));
                        block.properties.insert(key, value);
                    }
                    None => {
                        self.globals.push(GlobalDef {
                            key: key.clone(),
                            value: value.clone(),
                            path: path.to_owned(),
                            line: number,
                            user,
                        });
                        globals.push((key, value, path.to_owned(), number));
                    }
                },
                Line::Property(..) => {}
                Line::Error(reason) => {
                    if entry.outcome == Outcome::Loaded {
                        entry.outcome = fail(number, reason);
                    }
                    if !layered {
                        return entry;
                    }
                    if text.first() == Some(&b'[') {
                        self.blocks.extend(current.take());
                        orphan = true;
                    }
                }
            }
        }
        if let Some(block) = current {
            self.blocks.push(block);
        }
        entry
    }

    /// The blocks the shipped folder holds, whether or not it was read.
    pub fn shipped_blocks(fs: &RootFs, package_dir: &str) -> Result<Vec<Block>, FsError> {
        let Some(names) = list(fs, package_dir)? else {
            return Ok(Vec::new());
        };
        let mut bar = Bar {
            user_dir: String::new(),
            package_dir: package_dir.to_owned(),
            user_dir_exists: false,
            package_dir_exists: true,
            read: Vec::new(),
            files: Vec::new(),
            blocks: Vec::new(),
            globals: Vec::new(),
            fatal: false,
        };
        bar.folder(fs, package_dir, &names, false)?;
        Ok(bar.blocks)
    }
}

fn block_key(block: &Block) -> (String, String) {
    (
        block.name.clone(),
        block.get("instance").unwrap_or_default().to_owned(),
    )
}

fn fail(line: u32, reason: FailReason) -> Outcome {
    Outcome::Failed(Failure {
        line: Some(line),
        reason,
    })
}

fn join(dir: &str, name: &str) -> String {
    format!("{}/{name}", dir.trim_end_matches('/'))
}

/// The names of a folder's entries in byte order; `None` when it is not a
/// directory i3xrocks can list.
fn list(fs: &RootFs, dir: &str) -> Result<Option<Vec<String>>, FsError> {
    if !dir.starts_with('/') || fs.kind(dir)? != FileKind::Dir {
        return Ok(None);
    }
    match fs.read_dir(dir) {
        Ok(names) => Ok(Some(names)),
        Err(FsError::Io { .. }) => Ok(None),
        Err(e) => Err(e),
    }
}

/// What reading an entry gives.
enum Content {
    Bytes(Vec<u8>),
    Failed(FailReason),
}

fn read_entry(fs: &RootFs, path: &str) -> Result<Content, FsError> {
    let host = fs.host_path(path)?;
    if std::fs::read_link(&host).is_ok_and(|target| target == Path::new("/dev/null")) {
        return Ok(Content::Bytes(Vec::new()));
    }
    match fs.kind(path)? {
        FileKind::File => match fs.read(path) {
            Ok(Some(bytes)) => Ok(Content::Bytes(bytes)),
            Ok(None) => Ok(Content::Failed(FailReason::NotAFile)),
            Err(FsError::Io { .. }) => Ok(Content::Failed(FailReason::Unreadable)),
            Err(e) => Err(e),
        },
        FileKind::Other => {
            let resolved = fs.canonical(path)?.map(|p| fs.host_path(p)).transpose()?;
            let fifo = resolved
                .and_then(|h| std::fs::metadata(h).ok())
                .is_some_and(|m| m.file_type().is_fifo());
            Ok(if fifo {
                Content::Bytes(Vec::new())
            } else {
                Content::Failed(FailReason::NotAFile)
            })
        }
        FileKind::Dir | FileKind::Missing => Ok(Content::Failed(FailReason::NotAFile)),
    }
}

/// One line as i3xrocks's parser sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Line {
    Skip,
    Section(String),
    Property(String, String),
    Error(FailReason),
}

fn parse_line(text: &[u8]) -> Line {
    let lossy = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
    match text.first() {
        None | Some(b'#') => Line::Skip,
        Some(b'[') => match text.iter().position(|&b| b == b']') {
            None => Line::Error(FailReason::Syntax),
            Some(close) if close + 1 != text.len() => Line::Error(FailReason::TrailingCharacters),
            Some(close) => Line::Section(lossy(&text[1..close])),
        },
        Some(&c) if c.is_ascii_alphabetic() || c == b'_' => {
            match text.iter().position(|&b| b == b'=') {
                None => Line::Error(FailReason::MissingEquals),
                Some(eq) => Line::Property(lossy(&text[..eq]), lossy(&text[eq + 1..])),
            }
        }
        Some(_) => Line::Error(FailReason::Syntax),
    }
}

/// The folders of a status command in the shipped form,
/// `i3xrocks -u DIR -d DIR` (`~/` at the start of a folder expanding to
/// the home; without a home it stays, and such a folder is never found);
/// `None` for any other command.
pub fn folders(command: &str, home: Option<&str>) -> Option<(String, String)> {
    let words: Vec<&str> = command.split_ascii_whitespace().collect();
    let ["i3xrocks", "-u", user, "-d", package] = words.as_slice() else {
        return None;
    };
    let expand = |dir: &str| match (dir.strip_prefix("~/"), home) {
        (Some(rest), Some(home)) => format!("{}/{rest}", home.trim_end_matches('/')),
        _ => dir.to_owned(),
    };
    Some((expand(user), expand(package)))
}

/// Whether a name is a leftover: it starts with a dot, ends with `~`,
/// starts and ends with `#`, or ends with an editor or package-manager
/// suffix.
pub fn is_leftover(name: &str) -> bool {
    const SUFFIXES: [&str; 12] = [
        ".swp",
        ".swo",
        ".bak",
        ".orig",
        ".rej",
        ".dpkg-old",
        ".dpkg-new",
        ".dpkg-dist",
        ".dpkg-bak",
        ".ucf-old",
        ".ucf-new",
        ".ucf-dist",
    ];
    name.starts_with('.')
        || name.ends_with('~')
        || (name.len() >= 2 && name.starts_with('#') && name.ends_with('#'))
        || SUFFIXES.iter().any(|s| name.ends_with(s))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempTree;

    #[test]
    fn line_grammar() {
        assert_eq!(parse_line(b""), Line::Skip);
        assert_eq!(parse_line(b"# c"), Line::Skip);
        assert_eq!(parse_line(b" # c"), Line::Error(FailReason::Syntax));
        assert_eq!(parse_line(b"; c"), Line::Error(FailReason::Syntax));
        assert_eq!(parse_line(b"  "), Line::Error(FailReason::Syntax));
        assert_eq!(parse_line(b"[a]"), Line::Section("a".into()));
        assert_eq!(
            parse_line(b"[a] "),
            Line::Error(FailReason::TrailingCharacters)
        );
        assert_eq!(
            parse_line(b"[a]\r"),
            Line::Error(FailReason::TrailingCharacters)
        );
        assert_eq!(parse_line(b"[a"), Line::Error(FailReason::Syntax));
        assert_eq!(
            parse_line(b"command = x"),
            Line::Property("command ".into(), " x".into())
        );
        assert_eq!(
            parse_line(b"_k=v=w\r"),
            Line::Property("_k".into(), "v=w\r".into())
        );
        assert_eq!(parse_line(b"key"), Line::Error(FailReason::MissingEquals));
        assert_eq!(parse_line(b"1=2"), Line::Error(FailReason::Syntax));
    }

    #[test]
    fn folders_load_with_their_quirks() {
        let tree = TempTree::new();
        tree.file("/s/01_setup", "command=/s/$BLOCK_NAME\n");
        tree.file("/s/10_a", "[a]\ninterval=1\n");
        tree.file("/u/.x.swp", "[swap]\n");
        tree.file("/u/10_time", "[time]\ninterval=60");
        tree.file("/u/20_g", "label=L\n[g]\n[g]\nlabel=M\n");
        tree.file("/u/30_bad", "[c]\n  # indented\n[d]\n");
        tree.file("/u/40_skipped", "[e]\n");
        let fs = RootFs::new(tree.root()).unwrap();
        let bar = Bar::load(&fs, "/u", "/s").unwrap();
        assert_eq!(bar.read, ["/u", "/s"]);
        let names: Vec<&str> = bar.blocks.iter().map(|b| b.name.as_str()).collect();
        assert_eq!(names, ["swap", "time", "g", "g", "a"]);
        assert_eq!(bar.blocks[1].get("interval"), None);
        assert_eq!(bar.blocks[2].get("label"), Some("L"));
        assert_eq!(bar.blocks[3].get("label"), Some("M"));
        assert_eq!(bar.blocks[4].get("command"), Some("/s/$BLOCK_NAME"));
        assert_eq!(bar.blocks[0].get("command"), None);
        let outcome = |name: &str| bar.files.iter().find(|f| f.name == name).unwrap().outcome;
        assert_eq!(
            outcome("30_bad"),
            Outcome::Failed(Failure {
                line: Some(2),
                reason: FailReason::Syntax
            })
        );
        assert_eq!(outcome("40_skipped"), Outcome::NotRead);
        assert_eq!(
            bar.files
                .iter()
                .find(|f| f.name == "10_time")
                .unwrap()
                .dropped,
            Some(2)
        );
        assert!(!bar.fatal);
    }

    #[test]
    fn an_empty_user_folder_hides_everything_and_failures_end_in_the_error_entry() {
        let tree = TempTree::new();
        tree.dir("/u");
        tree.file("/s/10_a", "[a]\n");
        let fs = RootFs::new(tree.root()).unwrap();
        let bar = Bar::load(&fs, "/u", "/s").unwrap();
        assert!(bar.blocks.is_empty());
        assert_eq!(bar.read, ["/u"]);
        assert_eq!(bar.files[0].outcome, Outcome::NotRead);
        tree.dir("/u/sub");
        let bar = Bar::load(&fs, "/u", "/none").unwrap();
        assert!(bar.fatal);
        tree.link("/v/null", "/dev/null");
        tree.file("/v/long", format!("[a]\n{}", "x".repeat(LINE_BUFFER)));
        let bar = Bar::load(&fs, "/v", "/none").unwrap();
        assert_eq!(
            bar.files[0].outcome,
            Outcome::Failed(fail_at(2, FailReason::LineTooLong))
        );
        assert_eq!(bar.files[1].outcome, Outcome::NotRead);
        assert!(bar.blocks.is_empty());
    }

    fn fail_at(line: u32, reason: FailReason) -> Failure {
        Failure {
            line: Some(line),
            reason,
        }
    }

    #[test]
    fn status_commands_and_leftovers() {
        assert_eq!(
            folders(
                "i3xrocks -u ~/.config/x -d /usr/share/i3xrocks/conf.d",
                Some("/home/u")
            ),
            Some((
                "/home/u/.config/x".into(),
                "/usr/share/i3xrocks/conf.d".into()
            ))
        );
        assert_eq!(folders("i3xrocks -d /a -u /b", None), None);
        assert_eq!(folders("i3blocks", None), None);
        for name in [".a", "a~", "#a#", "a.swp", "a.dpkg-old", "a.ucf-dist"] {
            assert!(is_leftover(name), "{name}");
        }
        for name in ["a", "#a", "a.conf", "#"] {
            assert!(!is_leftover(name), "{name}");
        }
    }

    #[test]
    fn reasons_have_words() {
        let words: Vec<&str> = [
            FailReason::Syntax,
            FailReason::TrailingCharacters,
            FailReason::MissingEquals,
            FailReason::LineTooLong,
            FailReason::NotAFile,
            FailReason::Unreadable,
        ]
        .into_iter()
        .map(FailReason::as_str)
        .collect();
        assert_eq!(
            words,
            [
                "syntax",
                "trailing-characters",
                "missing-equals",
                "line-too-long",
                "not-a-file",
                "unreadable"
            ]
        );
    }

    #[test]
    fn links_to_dev_null_fifos_nul_bytes_and_sockets() {
        let tree = TempTree::new();
        tree.link("/w/a_null", "/dev/null")
            .file("/w/c_nul", "# blocks\n[x]\nlabel=a\0b\n")
            .socket("/w/d_socket")
            .file("/w/e_after", "[y]\n");
        let fifo = std::process::Command::new("mkfifo")
            .arg(tree.path("/w/b_fifo"))
            .status()
            .unwrap();
        assert!(fifo.success());
        let fs = RootFs::new(tree.root()).unwrap();
        let bar = Bar::load(&fs, "/w", "/none").unwrap();
        let outcomes: Vec<(&str, Outcome)> = bar
            .files
            .iter()
            .map(|f| (f.name.as_str(), f.outcome))
            .collect();
        // A link to /dev/null and a fifo read as empty files; a NUL byte
        // ends its line; a socket fails and the rest is not read.
        assert_eq!(
            outcomes,
            [
                ("a_null", Outcome::Loaded),
                ("b_fifo", Outcome::Loaded),
                ("c_nul", Outcome::Loaded),
                (
                    "d_socket",
                    Outcome::Failed(Failure {
                        line: None,
                        reason: FailReason::NotAFile
                    })
                ),
                ("e_after", Outcome::NotRead),
            ]
        );
        assert_eq!(bar.blocks[0].get("label"), Some("a"));
        assert_eq!(bar.blocks[0].origin("label"), Some(("/w/c_nul", 3)));
        assert_eq!(bar.blocks[0].origin("color"), None);
        assert!(bar.fatal);
    }

    #[test]
    fn files_and_folders_that_cannot_be_read() {
        let tree = TempTree::new();
        tree.file("/u/10_locked", "[a]\n").file("/s/10_b", "[b]\n");
        let mode = |path: &str, mode: u32| {
            std::fs::set_permissions(
                tree.path(path),
                std::os::unix::fs::PermissionsExt::from_mode(mode),
            )
            .unwrap();
        };
        mode("/u/10_locked", 0o000);
        let fs = RootFs::new(tree.root()).unwrap();
        let bar = Bar::load(&fs, "/u", "/s").unwrap();
        assert_eq!(
            bar.files[0].outcome,
            Outcome::Failed(Failure {
                line: None,
                reason: FailReason::Unreadable
            })
        );
        // The shipped folder takes over.
        assert_eq!(bar.read, ["/u", "/s"]);
        // A user folder that cannot be listed counts as absent.
        mode("/u", 0o000);
        let bar = Bar::load(&fs, "/u", "/s").unwrap();
        mode("/u", 0o755);
        assert!(!bar.user_dir_exists);
        assert_eq!(bar.read, ["/s"]);
        // A file too large to read is an error of the reader.
        tree.file("/v/big", "");
        std::fs::File::options()
            .write(true)
            .open(tree.path("/v/big"))
            .unwrap()
            .set_len(crate::rootfs::MAX_FILE_SIZE + 1)
            .unwrap();
        assert!(matches!(
            Bar::load(&fs, "/v", "/s"),
            Err(FsError::TooLarge(_))
        ));
        // The shipped blocks of a folder that is not there are none.
        assert!(Bar::shipped_blocks(&fs, "/none").unwrap().is_empty());
        assert_eq!(Bar::shipped_blocks(&fs, "/s").unwrap()[0].name, "b");
    }
}

#[cfg(test)]
mod layered_tests {
    use super::*;
    use crate::testutil::TempTree;

    #[test]
    fn layered_line_limit_does_not_stop_later_files() {
        let tree = TempTree::new();
        let prefix = "label=";
        let limit = 16 * 1024 * 1024;
        let boundary = format!("{prefix}{}\n", "x".repeat(limit - prefix.len()));
        tree.file("/configs/17_oversized", boundary)
            .file("/configs/18_following", "[next]\n");
        let fs = RootFs::new(tree.root()).unwrap();
        let bar = Bar::load_layered(&fs, "/personal", "/configs");
        assert_eq!(bar.read, ["/configs"]);
        assert_eq!(
            bar.files[0].outcome,
            Outcome::Failed(Failure {
                line: None,
                reason: FailReason::Unreadable,
            })
        );
        assert_eq!(bar.files[1].outcome, Outcome::Loaded);
        assert_eq!(bar.blocks[0].name, "next");
        assert!(!bar.fatal);
    }

    #[test]
    fn an_overlay_preserves_other_instances_and_its_explicit_settings() {
        let tree = TempTree::new();
        tree.file(
            "/defaults/10_interfaces",
            "[iface]\ninstance=lan\nlabel=copper\ninterval=5\n[iface]\ninstance=wlan\nlabel=radio\n",
        )
        .file(
            "/custom/20_interface",
            "extra=global\n[iface]\ninstance=lan\nlabel=office\n",
        );
        let fs = RootFs::new(tree.root()).unwrap();
        let bar = Bar::load_layered(&fs, "/custom", "/defaults");
        assert_eq!(bar.blocks.len(), 2);
        assert_eq!(bar.blocks[0].get("instance"), Some("wlan"));
        assert_eq!(bar.blocks[0].get("label"), Some("radio"));
        let ethernet = &bar.blocks[1];
        assert_eq!(ethernet.get("instance"), Some("lan"));
        assert_eq!(ethernet.get("label"), Some("office"));
        assert_eq!(ethernet.get("interval"), Some("5"));
        assert_eq!(ethernet.get("extra"), None);
        assert_eq!(
            ethernet.origin("interval"),
            Some(("/defaults/10_interfaces", 4))
        );
        assert_eq!(ethernet.origin("label"), Some(("/custom/20_interface", 4)));
    }

    #[test]
    fn user_files_mask_names_and_move_overlaid_blocks_after_shipped_blocks() {
        let tree = TempTree::new();
        tree.file("/defaults/01_setup", "interval=6\n")
            .file("/defaults/24_transfer", "[throughput]\ncolor=#bbddbb\n")
            .file("/defaults/26_gauge", "[barometer]\n")
            .file("/defaults/31_cabinet", "[cabinet_sensor]\n")
            .file("/personal/29_interval", "interval=14\n")
            .dir("/personal/26_gauge")
            .file("/personal/45_transfer_label", "[throughput]\nlabel=LAN\n");
        let fs = RootFs::new(tree.root()).unwrap();
        let bar = Bar::load_layered(&fs, "/personal", "/defaults");
        let names: Vec<_> = bar.blocks.iter().map(|block| block.name.as_str()).collect();
        assert_eq!(names, ["cabinet_sensor", "throughput"]);
        assert_eq!(bar.blocks[0].get("interval"), Some("14"));
        assert_eq!(bar.blocks[1].get("color"), Some("#bbddbb"));
        assert_eq!(bar.blocks[1].get("label"), Some("LAN"));
        assert_eq!(bar.blocks[1].path, "/personal/45_transfer_label");
    }

    #[test]
    fn malformed_sections_leave_the_following_valid_blocks_intact() {
        let tree = TempTree::new();
        tree.file(
            "/personal/16_lighting",
            "[lamps]\n[cutoff\nlumens=12\n[dimmer]\nmissing_equals\ninterval=18\n",
        )
        .file("/defaults/22_power", "[power_meter]\n")
        .file("/personal/57_pending", "[pending]");
        let fs = RootFs::new(tree.root()).unwrap();
        let bar = Bar::load_layered(&fs, "/personal", "/defaults");
        assert!(matches!(
            bar.files[0].outcome,
            Outcome::Failed(Failure { line: Some(2), .. })
        ));
        assert_eq!(
            bar.blocks
                .iter()
                .map(|block| block.name.as_str())
                .collect::<Vec<_>>(),
            ["lamps", "dimmer", "power_meter"]
        );
        assert_eq!(bar.blocks[1].get("interval"), Some("18"));
        assert!(bar.blocks.iter().all(|block| block.get("lumens").is_none()));
        assert_eq!(bar.files[2].dropped, Some(1));
    }
}
