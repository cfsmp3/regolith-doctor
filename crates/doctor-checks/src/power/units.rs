//! User units as the user manager finds them, from files alone.
//!
//! A unit name is looked up in `~/.config/systemd/user`, `/etc/systemd/user`,
//! `/usr/local/lib/systemd/user` and `/usr/lib/systemd/user`, in that
//! order; the first entry of that name decides. An empty regular file, or a
//! link to `/dev/null`, there masks the unit. A unit is usable when the
//! first entry is a real unit whose `ExecStart=` program is present.

use doctor_core::session::join;
use doctor_core::session::programs;
use doctor_core::{Evidence, FileKind, FsError, RootFs};

/// The system directories of user units, highest priority first.
pub(super) const SYSTEM_DIRS: [&str; 3] = [
    "/etc/systemd/user",
    "/usr/local/lib/systemd/user",
    "/usr/lib/systemd/user",
];

/// The directory the packages install user units into.
pub(crate) const PACKAGE_DIR: &str = "/usr/lib/systemd/user";

/// Where systemd looks for an `ExecStart=` program given without a path.
const EXEC_PATH: [&str; 4] = ["/usr/local/sbin", "/usr/local/bin", "/usr/sbin", "/usr/bin"];

/// The prefixes systemd allows before an `ExecStart=` program.
const EXEC_PREFIXES: [char; 4] = ['-', '@', '!', '+'];

/// The user-unit directories in priority order: the home's first, when
/// the run has a home.
pub(crate) fn dirs(home: Option<&str>) -> Vec<String> {
    let mut dirs = Vec::new();
    if let Some(home) = home {
        dirs.push(join(home, ".config/systemd/user"));
    }
    dirs.extend(SYSTEM_DIRS.iter().map(|d| (*d).to_owned()));
    dirs
}

/// The first entry of a unit name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Unit {
    /// No entry of that name.
    Absent,
    /// The first entry masks the unit.
    Masked(String),
    /// The first entry is a unit file.
    Real {
        /// The file, as a path inside the root.
        path: String,
        /// Its text.
        text: String,
    },
}

/// Whether the entry at `path` is a link that leads to `/dev/null`.
pub(crate) fn links_to_null(fs: &RootFs, path: &str) -> Result<bool, FsError> {
    if !fs.is_link(path)? {
        return Ok(false);
    }
    if fs
        .link_target(path)?
        .is_some_and(|t| t.as_os_str() == "/dev/null")
    {
        return Ok(true);
    }
    Ok(fs
        .canonical(path)?
        .is_some_and(|c| c.as_os_str() == "/dev/null"))
}

/// What the entry at `path` is: `None` when nothing that counts is there
/// (no entry, a dangling link, a directory).
fn entry(fs: &RootFs, path: &str) -> Result<Option<Unit>, FsError> {
    if !fs.entry_exists(path)? {
        return Ok(None);
    }
    if links_to_null(fs, path)? {
        return Ok(Some(Unit::Masked(path.to_owned())));
    }
    if fs.kind(path)? != FileKind::File {
        return Ok(None);
    }
    let bytes = fs.read(path)?.unwrap_or_default();
    if bytes.is_empty() {
        return Ok(Some(Unit::Masked(path.to_owned())));
    }
    Ok(Some(Unit::Real {
        path: path.to_owned(),
        text: String::from_utf8_lossy(&bytes).into_owned(),
    }))
}

/// The first entry of a unit name in the user-unit order.
pub(crate) fn find(fs: &RootFs, home: Option<&str>, name: &str) -> Result<Unit, FsError> {
    for dir in dirs(home) {
        if let Some(unit) = entry(fs, &join(&dir, name))? {
            return Ok(unit);
        }
    }
    Ok(Unit::Absent)
}

/// The first entry of a unit name in the user-unit order, as [`find`]
/// gives it, and whether any entry of that name is real (not masking), in
/// one scan.
pub(super) fn find_with_real(
    fs: &RootFs,
    home: Option<&str>,
    name: &str,
) -> Result<(Unit, bool), FsError> {
    let mut first = None;
    let mut real = false;
    for dir in dirs(home) {
        if let Some(unit) = entry(fs, &join(&dir, name))? {
            real |= matches!(unit, Unit::Real { .. });
            first.get_or_insert(unit);
        }
    }
    Ok((first.unwrap_or(Unit::Absent), real))
}

/// A unit's `ExecStart=` command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ExecStart {
    /// Its line.
    pub line: u32,
    /// Its words, the program first, prefixes removed.
    pub words: Vec<String>,
}

impl ExecStart {
    /// The program word.
    pub fn program(&self) -> &str {
        self.words.first().map_or("", String::as_str)
    }
}

/// Splits a command line into words: blanks separate them except inside
/// double or single quotes, which are removed.
pub(crate) fn command_words(value: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut current = String::new();
    let mut started = false;
    let mut quote: Option<char> = None;
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (None, ' ' | '\t') => {
                if started {
                    words.push(std::mem::take(&mut current));
                    started = false;
                }
            }
            (None, '"' | '\'') => {
                quote = Some(c);
                started = true;
            }
            (Some(q), c) if c == q => quote = None,
            (_, '\\') => {
                current.extend(chars.next());
                started = true;
            }
            (_, c) => {
                current.push(c);
                started = true;
            }
        }
    }
    if started {
        words.push(current);
    }
    words
}

/// The `ExecStart=` of a unit's `[Service]` section that is in force: the
/// first one after the last empty assignment, which resets the list.
pub(crate) fn exec_start(text: &str) -> Option<ExecStart> {
    let mut section = String::new();
    let mut found: Option<ExecStart> = None;
    for (index, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.starts_with('[') && line.ends_with(']') {
            section = line[1..line.len() - 1].to_owned();
            continue;
        }
        if section != "Service" || line.starts_with(['#', ';']) {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if key.trim() != "ExecStart" {
            continue;
        }
        let value = value.trim().trim_start_matches(EXEC_PREFIXES);
        if value.is_empty() {
            found = None;
        } else if found.is_none() {
            found = Some(ExecStart {
                line: index as u32 + 1,
                words: command_words(value),
            });
        }
    }
    found
}

/// Whether a unit's program is present: an absolute path that leads to an
/// executable file, or a name found in systemd's search path.
pub(crate) fn program_present(fs: &RootFs, program: &str) -> Result<bool, FsError> {
    let search: Vec<String> = EXEC_PATH.iter().map(|d| (*d).to_owned()).collect();
    Ok(programs::resolve(fs, program, Some(&search))?.may_exist())
}

/// Why a unit cannot run, as evidence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Unusable {
    /// No entry of that name.
    Absent(String),
    /// The first entry masks it.
    Masked(String),
    /// The unit has no `ExecStart=`.
    NoCommand(String),
    /// Its program is missing.
    NoProgram {
        /// The unit file.
        unit: String,
        /// The `ExecStart=` line.
        line: u32,
        /// The program.
        program: String,
    },
}

impl Unusable {
    /// The evidence: a missing unit or mask by path, a missing program at
    /// the unit's `ExecStart=` line.
    pub fn evidence(&self, name: &str) -> Evidence {
        match self {
            Unusable::Absent(path) => {
                Evidence::file(path).with_note(format!("{name} is not installed"))
            }
            Unusable::Masked(path) => Evidence::file(path).with_note(format!("{name} is masked")),
            Unusable::NoCommand(path) => {
                Evidence::file(path).with_note(format!("{name} has no ExecStart= command"))
            }
            Unusable::NoProgram {
                unit,
                line,
                program,
            } => Evidence::file(unit)
                .at_line(*line)
                .with_note(format!("{program}, the program {name} runs, is missing")),
        }
    }
}

/// A usable unit: its file and command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Usable {
    /// The unit file.
    pub path: String,
    /// Its command.
    pub exec: ExecStart,
}

/// Whether a unit can run, and why not.
pub(crate) fn usable(
    fs: &RootFs,
    home: Option<&str>,
    name: &str,
) -> Result<Result<Usable, Unusable>, FsError> {
    let (path, text) = match find(fs, home, name)? {
        Unit::Absent => return Ok(Err(Unusable::Absent(join(PACKAGE_DIR, name)))),
        Unit::Masked(path) => return Ok(Err(Unusable::Masked(path))),
        Unit::Real { path, text } => (path, text),
    };
    let Some(exec) = exec_start(&text) else {
        return Ok(Err(Unusable::NoCommand(path)));
    };
    if !program_present(fs, exec.program())? {
        return Ok(Err(Unusable::NoProgram {
            unit: path,
            line: exec.line,
            program: exec.program().to_owned(),
        }));
    }
    Ok(Ok(Usable { path, exec }))
}

/// Whether a `<target>.wants/<unit>` entry makes the target want the unit:
/// the first such entry in the user-unit order must lead, inside the root,
/// to a unit file of that name. `Err` holds the evidence when it does not.
pub(super) fn wanted(
    fs: &RootFs,
    home: Option<&str>,
    target: &str,
    unit: &str,
) -> Result<Result<String, Evidence>, FsError> {
    let rel = format!("{target}.wants/{unit}");
    for dir in dirs(home) {
        let path = join(&dir, &rel);
        if !fs.entry_exists(&path)? {
            continue;
        }
        let leads = match fs.canonical(&path)? {
            Some(real) => {
                let real = real.to_string_lossy().into_owned();
                real.rsplit('/').next() == Some(unit) && fs.kind(&real)? == FileKind::File
            }
            None => false,
        };
        return Ok(if leads {
            Ok(path)
        } else {
            Err(Evidence::file(&path).with_note(format!(
                "this link does not lead to {unit}, so {target} does not start it"
            )))
        });
    }
    Ok(Err(Evidence::file(join(SYSTEM_DIRS[0], &rel)).with_note(
        format!("no {target}.wants link starts {unit} with the session"),
    )))
}

/// Whether a swayidle command line passes `-C`, as its option parser reads
/// it: an option word holding `C` (`-C`, `-Cpath`, `-wC`).
pub(super) fn passes_config(words: &[String]) -> bool {
    for word in words.iter().skip(1) {
        if word == "--" {
            return false;
        }
        let Some(flags) = word.strip_prefix('-') else {
            continue;
        };
        if flags.is_empty() {
            continue;
        }
        for flag in flags.chars() {
            match flag {
                'C' => return true,
                // `-S` takes the rest of the word, or the next word, as its
                // argument.
                'S' => break,
                _ => {}
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exec_start_strips_prefixes_and_honours_resets() {
        let unit = "[Unit]\nExecStart=/nope\n[Service]\nExecStart=-@!+/usr/bin/a b\n";
        let exec = exec_start(unit).unwrap();
        assert_eq!(exec.line, 4);
        assert_eq!(exec.words, ["/usr/bin/a", "b"]);
        let reset = "[Service]\nExecStart=/usr/bin/a\nExecStart=\nExecStart=!!/usr/bin/b\n";
        assert_eq!(exec_start(reset).unwrap().program(), "/usr/bin/b");
        assert_eq!(exec_start("[Service]\nType=exec\n"), None);
        let argv0 = "[Service]\nExecStart=@/usr/bin/swayidle sway-idle -w\n";
        assert_eq!(exec_start(argv0).unwrap().program(), "/usr/bin/swayidle");
    }

    #[test]
    fn config_option_detection() {
        let words = |s: &str| command_words(s);
        assert!(passes_config(&words(
            "/usr/bin/swayidle -w -C %t/regolith-powerd/swayidle.conf"
        )));
        assert!(passes_config(&words("swayidle -wC /x")));
        assert!(passes_config(&words("swayidle -C/x")));
        assert!(!passes_config(&words(
            "swayidle -w timeout 300 'swaylock -C'"
        )));
        assert!(!passes_config(&words("swayidle -S seat-C -w")));
        assert!(!passes_config(&words("swayidle -- -C x")));
        assert!(passes_config(&words("swayidle - -C x")));
    }

    #[test]
    fn exec_start_keeps_the_first_command_and_unescapes_its_words() {
        let unit = "[Service]\nnot an assignment\nExecStart=/bin/example file\\ name \nExecStart=/bin/other\n";
        let exec = exec_start(unit).unwrap();
        assert_eq!(exec.line, 3);
        assert_eq!(exec.words, ["/bin/example", "file name"]);
        assert_eq!(command_words("swayidle -w "), ["swayidle", "-w"]);
    }
}
