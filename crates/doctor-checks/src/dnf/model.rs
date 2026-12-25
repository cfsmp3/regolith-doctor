//! A files-only model of dnf5's effective repository configuration.
//!
//! Everything is read through [`RootFs`]; no program runs, no rpm database
//! or network is touched. The rules encoded here are the ones
//! `docs/checks/DNF-001.md` to `DNF-005.md` describe: main configuration
//! from defaults, drop-ins and `dnf.conf`; repository files with
//! first-definition-wins duplicates; override files merged by file name
//! across the two directories with glob sections; the INI quirks; variable
//! expansion; and the parse errors that make dnf read no repository at all.

use std::collections::BTreeMap;

use doctor_core::os_release::{self, OsRelease};
use doctor_core::rootfs::{FileKind, FsError, RootFs};

use crate::data::{self, Copr};

/// The kernel machine name file.
const KERNEL_ARCH_FILE: &str = "/proc/sys/kernel/arch";
/// The `[main]` configuration file.
const DNF_CONF: &str = "/etc/dnf/dnf.conf";
/// The main drop-in directories, `/usr/share` first; their files apply as
/// one list ordered by file name, and a regular file in the second hides
/// the same-named file in the first.
const MAIN_DROPINS: [&str; 2] = ["/usr/share/dnf5/libdnf.conf.d", "/etc/dnf/libdnf5.conf.d"];
/// The override directories, `/usr/share` first; a regular file in the
/// second hides the same-named file in the first.
const OVERRIDE_USR: &str = "/usr/share/dnf5/repos.override.d";
const OVERRIDE_ETC: &str = "/etc/dnf/repos.override.d";
/// The file `dnf config-manager setopt` writes.
pub(crate) const CONFIG_MANAGER_FILE: &str = "/etc/dnf/repos.override.d/99-config_manager.repo";

/// A file and a 1-based line in it, as paths inside the root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Line {
    pub path: String,
    pub line: u32,
}

/// Which kind of Fedora family system this is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Platform {
    /// `ID=fedora`.
    Fedora,
    /// A derivative whose `ID_LIKE` names `fedora` and that is not in the
    /// RHEL family.
    Derivative,
    /// Anything else.
    Other,
}

/// The platform of an os-release file.
pub(crate) fn platform(osr: &OsRelease) -> Platform {
    let table = data::platforms();
    let id = osr.id();
    if id == "fedora" {
        return Platform::Fedora;
    }
    let id_like = osr.id_like();
    let rhel = std::iter::once(&id)
        .chain(id_like.iter())
        .any(|d| table.rhel_family.contains(d));
    if rhel {
        return Platform::Other;
    }
    if id_like.iter().any(|d| d == "fedora") {
        return Platform::Derivative;
    }
    Platform::Other
}

/// The release os-release alone decides: `rawhide` when
/// `REDHAT_SUPPORT_PRODUCT_VERSION` says so, else `VERSION_ID`.
fn detected_release(osr: &OsRelease) -> Option<String> {
    if osr
        .get("REDHAT_SUPPORT_PRODUCT_VERSION")
        .is_some_and(|v| v.eq_ignore_ascii_case("rawhide"))
    {
        return Some("rawhide".to_owned());
    }
    osr.non_empty("VERSION_ID").map(str::to_owned)
}

/// The effective `releasever` of a Fedora system, and the variables file
/// it came from when it did. `None` when the release cannot be told.
///
/// Only the main configuration (for `varsdir`) and the `releasever` files
/// are read: an unreadable variables file of another name does not stop
/// the release from being told.
pub(crate) fn release(
    fs: &RootFs,
    osr: &OsRelease,
) -> Result<(Option<String>, Option<String>), FsError> {
    let main = MainConfig::load(fs)?;
    match release_var(fs, &main)? {
        Some((value, path)) => Ok((Some(value), Some(path))),
        None => Ok((detected_release(osr), None)),
    }
}

/// The `releasever` variables file that wins (the last `varsdir` directory
/// holding a regular file of that name) and its value.
fn release_var(fs: &RootFs, main: &MainConfig) -> Result<Option<(String, String)>, FsError> {
    let mut found = None;
    for dir in &main.varsdirs(fs)? {
        let path = in_directory(dir, "releasever");
        if let Some(text) = fs.read_to_string(&path)? {
            found = Some((first_line(&text), path));
        }
    }
    Ok(found)
}

/// A variable's value: the file's first line, without the line feed and
/// without trimming.
fn first_line(text: &str) -> String {
    text.split('\n').next().unwrap_or("").to_owned()
}

// ---------------------------------------------------------------- INI files

/// A parsed INI file in dnf's dialect.
#[derive(Debug, Clone, Default)]
pub(crate) struct IniFile {
    /// The sections, in file order; a repeated name appears twice.
    pub sections: Vec<IniSection>,
    /// The first parse error, `(line, kind)` with kind `no-section` or
    /// `no-equals`.
    pub error: Option<(u32, &'static str)>,
}

/// One `[section]`.
#[derive(Debug, Clone)]
pub(crate) struct IniSection {
    /// The header text between the brackets, verbatim.
    pub name: String,
    /// The 1-based line of the header.
    pub header_line: u32,
    /// `(key, raw value, first line of the assignment)`, in file order.
    pub entries: Vec<(String, String, u32)>,
}

/// Parses the text of an INI file. Only the first error is recorded.
pub(crate) fn parse_ini(text: &str) -> IniFile {
    let mut file = IniFile::default();
    for (index, raw) in text.split('\n').enumerate() {
        let line_no = index as u32 + 1;
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        let trimmed = line.trim_start();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with(';') {
            continue;
        }
        // A line whose first non-blank character is `[` is a header, as
        // dnf5 reads it: the first `]` closes it, an indented `[id]` and
        // `[id] ` are sections, and behind the closing bracket only blanks
        // and a `#` or `;` comment may stand (`[id] # x ]` is `id`); blanks
        // inside the brackets stay. Other text behind the bracket, or a
        // bracket that never closes, is a parse error whose kind follows
        // from the place in the file. The header test comes before the
        // continuation test: leading blanks do not turn a header into a
        // continuation.
        if let Some(inner) = trimmed.strip_prefix('[') {
            let header = inner.find(']').and_then(|close| {
                let tail = inner[close + 1..].trim_start_matches([' ', '\t']);
                (tail.is_empty() || tail.starts_with(['#', ';'])).then(|| &inner[..close])
            });
            match header {
                Some(name) => file.sections.push(IniSection {
                    name: name.to_owned(),
                    header_line: line_no,
                    entries: Vec::new(),
                }),
                None => {
                    if file.error.is_none() {
                        let kind = if file.sections.is_empty() {
                            "no-section"
                        } else {
                            "no-equals"
                        };
                        file.error = Some((line_no, kind));
                    }
                }
            }
            continue;
        }
        if line.starts_with(char::is_whitespace) {
            // A continuation of the previous key's value.
            match file.sections.last_mut().and_then(|s| s.entries.last_mut()) {
                Some((_, value, _)) => {
                    value.push('\n');
                    value.push_str(trimmed);
                }
                None => {
                    if file.error.is_none() {
                        let kind = if file.sections.is_empty() {
                            "no-section"
                        } else {
                            "no-equals"
                        };
                        file.error = Some((line_no, kind));
                    }
                }
            }
            continue;
        }
        let kind = if file.sections.is_empty() {
            "no-section"
        } else {
            "no-equals"
        };
        // Any content line ahead of the first header is `no-section`, even
        // a well-formed assignment.
        match (file.sections.last_mut(), line.split_once('=')) {
            (Some(section), Some((key, value))) if !key.trim().is_empty() => {
                section
                    .entries
                    .push((key.trim().to_owned(), value.trim().to_owned(), line_no));
            }
            _ => {
                if file.error.is_none() {
                    file.error = Some((line_no, kind));
                }
            }
        }
    }
    file
}

/// The merged entries of the sections with one name: later sections merge
/// into the first, and a repeated key stays at the position of its first
/// assignment with the raw value of its last. Values are `(raw value, line
/// of the last assignment)`, in the file order of each key's first
/// assignment, which is the order they are applied in: of `pkg_gpgcheck`
/// and `gpgcheck`, the spelling first assigned later decides.
pub(crate) fn merged_entries<'a>(
    sections: impl Iterator<Item = &'a IniSection>,
) -> Vec<(String, String, u32)> {
    let mut order: Vec<String> = Vec::new();
    let mut map: BTreeMap<String, (String, u32)> = BTreeMap::new();
    for section in sections {
        for (key, value, line) in &section.entries {
            if !map.contains_key(key) {
                order.push(key.clone());
            }
            map.insert(key.clone(), (value.clone(), *line));
        }
    }
    order
        .into_iter()
        .map(|key| {
            let (value, line) = map[&key].clone();
            (key, value, line)
        })
        .collect()
}

/// The sections of a file with same-named sections merged where the first
/// of them stood, each key keeping its last raw value (see
/// [`merged_entries`]).
pub(crate) fn merged_sections(sections: &[IniSection]) -> Vec<IniSection> {
    let mut out: Vec<IniSection> = Vec::new();
    for section in sections {
        if out.iter().any(|s| s.name == section.name) {
            continue;
        }
        let same = sections.iter().filter(|s| s.name == section.name);
        out.push(IniSection {
            name: section.name.clone(),
            header_line: section.header_line,
            entries: merged_entries(same),
        });
    }
    out
}

/// A boolean value in dnf's words; `None` when invalid.
pub(crate) fn parse_bool(value: &str) -> Option<bool> {
    match value.to_ascii_lowercase().as_str() {
        "1" | "yes" | "true" | "on" => Some(true),
        "0" | "no" | "false" | "off" => Some(false),
        _ => None,
    }
}

// ------------------------------------------------------------ main config

/// The effective main configuration.
#[derive(Debug, Clone)]
pub(crate) struct MainConfig {
    /// The `reposdir` items as written; [`MainConfig::reposdirs`] gives
    /// the directories they name.
    pub reposdir: Vec<String>,
    /// The `varsdir` items as written; [`MainConfig::varsdirs`] gives the
    /// directories they name.
    pub varsdir: Vec<String>,
    /// The main `pkg_gpgcheck` value and where it was set; `None` for the
    /// built-in default (false).
    pub pkg_gpgcheck: Option<(bool, Line)>,
    /// The main `sslverify` value and where it was set; `None` for the
    /// built-in default (true).
    pub sslverify: Option<(bool, Line)>,
    /// The main `install_weak_deps` value and where it was set; `None`
    /// for the built-in default (true).
    pub install_weak_deps: Option<(bool, Line)>,
    /// `(path, line, kind)` of the first parse error of each main drop-in
    /// or `dnf.conf` that has one.
    pub parse_errors: Vec<(String, u32, &'static str)>,
    /// The `protected_packages` items: package names and `glob:<path>`
    /// items naming files of names. Each assignment adds its items, as
    /// for every list option dnf5 appends to; an empty value, or one
    /// whose first item is empty, drops the items before it.
    pub protected_packages: Vec<String>,
}

impl MainConfig {
    fn load(fs: &RootFs) -> Result<MainConfig, FsError> {
        let mut config = MainConfig {
            reposdir: [
                "/etc/yum.repos.d",
                "/etc/distro.repos.d",
                "/usr/share/dnf5/repos.d",
            ]
            .iter()
            .map(|s| s.to_string())
            .collect(),
            varsdir: ["/usr/share/dnf5/vars.d", "/etc/dnf/vars"]
                .iter()
                .map(|s| s.to_string())
                .collect(),
            pkg_gpgcheck: None,
            sslverify: None,
            install_weak_deps: None,
            parse_errors: Vec::new(),
            protected_packages: vec![
                "dnf5".to_owned(),
                "glob:/etc/dnf/protected.d/*.conf".to_owned(),
            ],
        };
        // The drop-ins of both directories form one list ordered by file
        // name (byte order); a regular file in the second directory hides
        // the same-named one in the first.
        let mut by_name: BTreeMap<String, String> = BTreeMap::new();
        for name in fs.read_dir(MAIN_DROPINS[0])? {
            if name.ends_with(".conf") {
                by_name.insert(name.clone(), format!("{}/{name}", MAIN_DROPINS[0]));
            }
        }
        for name in fs.read_dir(MAIN_DROPINS[1])? {
            if !name.ends_with(".conf") {
                continue;
            }
            let path = format!("{}/{name}", MAIN_DROPINS[1]);
            if fs.kind(&path)? == FileKind::File {
                by_name.insert(name, path);
            }
        }
        let mut files: Vec<String> = by_name.into_values().collect();
        files.push(DNF_CONF.to_owned());
        for path in files {
            let Some(text) = fs.read_to_string(&path)? else {
                continue;
            };
            let ini = parse_ini(&text);
            if let Some((line, kind)) = ini.error {
                config.parse_errors.push((path.clone(), line, kind));
            }
            let main_sections: Vec<&IniSection> =
                ini.sections.iter().filter(|s| s.name == "main").collect();
            for (key, value, line) in merged_entries(main_sections.into_iter()) {
                let at = Line {
                    path: path.clone(),
                    line,
                };
                match key.as_str() {
                    "reposdir" => config.reposdir = split_list(&value),
                    "varsdir" => config.varsdir = split_list(&value),
                    "pkg_gpgcheck" | "gpgcheck" => {
                        if let Some(value) = parse_bool(&value) {
                            config.pkg_gpgcheck = Some((value, at));
                        }
                    }
                    "install_weak_deps" => {
                        if let Some(value) = parse_bool(&value) {
                            config.install_weak_deps = Some((value, at));
                        }
                    }
                    "sslverify" => {
                        if let Some(value) = parse_bool(&value) {
                            config.sslverify = Some((value, at));
                        }
                    }
                    "protected_packages" => {
                        if value.is_empty() || value.starts_with(',') {
                            config.protected_packages.clear();
                        }
                        config.protected_packages.extend(split_list(&value));
                    }
                    _ => {}
                }
            }
        }
        Ok(config)
    }

    /// The `reposdir` directories (see [`directory_list`]). Only the
    /// checks that read repository files look them up, so a link loop in
    /// one fails those checks alone.
    pub(crate) fn reposdirs(&self, fs: &RootFs) -> Result<Vec<String>, FsError> {
        directory_list(fs, &self.reposdir)
    }

    /// The `varsdir` directories (see [`directory_list`]). Only the checks
    /// that read variables files look them up.
    pub(crate) fn varsdirs(&self, fs: &RootFs) -> Result<Vec<String>, FsError> {
        directory_list(fs, &self.varsdir)
    }
}

/// The main configuration's `install_weak_deps` (see
/// [`MainConfig::install_weak_deps`]), on any system: with it false, `dnf
/// install` leaves Recommended packages out.
pub(crate) fn install_weak_deps(fs: &RootFs) -> Result<Option<(bool, Line)>, FsError> {
    Ok(MainConfig::load(fs)?.install_weak_deps)
}

/// The `protected_packages` items of the main configuration (see
/// [`MainConfig::protected_packages`]), on any system: `dnf autoremove`
/// keeps those packages and what they need.
pub(crate) fn protected_packages(fs: &RootFs) -> Result<Vec<String>, FsError> {
    Ok(MainConfig::load(fs)?.protected_packages)
}

/// Splits a list value at dnf5's separators: commas, spaces, tabs and the
/// line feeds continuation lines leave. Any other control character (a
/// form feed, a carriage return inside a line) stays inside its item.
pub(crate) fn split_list(value: &str) -> Vec<String> {
    value
        .split([',', ' ', '\t', '\n'])
        .filter(|item| !item.is_empty())
        .map(str::to_owned)
        .collect()
}

/// The normal form of a directory inside the root, or `None` when the
/// path leads nowhere. Runs of `/` shorten to one and `.` segments drop
/// out. A `..` resolves as the root rules resolve it: the path before it
/// is looked up with its links followed, and `..` then leaves the
/// directory that lookup ends in (never climbing above the root), so
/// `/alias/../repos` with `/alias -> /srv/inside` is `/srv/repos`. When
/// the path before a `..` leads nowhere or is not a directory, the whole
/// path leads nowhere. Segments no `..` follows keep their link names, so
/// evidence shows a link's target only where a `..` made dnf go through it.
pub(crate) fn normal_directory(fs: &RootFs, path: &str) -> Result<Option<String>, FsError> {
    let mut parts: Vec<String> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                if parts.is_empty() {
                    continue;
                }
                let before = format!("/{}", parts.join("/"));
                if fs.kind(&before)? != FileKind::Dir {
                    return Ok(None);
                }
                // A directory whose real path is not UTF-8 names no
                // directory the configuration could have meant.
                let Some(real) = fs
                    .canonical(&before)?
                    .and_then(|real| real.to_str().map(str::to_owned))
                else {
                    return Ok(None);
                };
                parts = real
                    .split('/')
                    .filter(|p| !p.is_empty())
                    .map(str::to_owned)
                    .collect();
                parts.pop();
            }
            _ => parts.push(part.to_owned()),
        }
    }
    Ok(Some(format!("/{}", parts.join("/"))))
}

/// `reposdir` or `varsdir` items as the directories they name, each in its
/// normal form. A directory named twice, under any spelling, is read once,
/// at its first position, so it cannot shadow itself. An item that leads
/// nowhere names no directory and is left out.
fn directory_list(fs: &RootFs, items: &[String]) -> Result<Vec<String>, FsError> {
    let mut dirs: Vec<String> = Vec::new();
    for item in items {
        let Some(dir) = normal_directory(fs, item)? else {
            continue;
        };
        if !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    Ok(dirs)
}

/// The path of an entry of a directory in normal form; the root itself
/// adds no second `/`.
pub(crate) fn in_directory(dir: &str, name: &str) -> String {
    format!("{}/{name}", dir.trim_end_matches('/'))
}

// --------------------------------------------------------------- variables

/// Variable names and, per name, a value or the file it came from.
type VarMap = BTreeMap<String, String>;

/// Reads the variables files of the `varsdir` list: every regular file,
/// whose value is its first line without the line feed and without
/// trimming. Later directories win. Returns the values and, for each
/// name, the file it came from.
fn load_vars(fs: &RootFs, main: &MainConfig) -> Result<(VarMap, VarMap), FsError> {
    let mut values = BTreeMap::new();
    let mut sources = BTreeMap::new();
    for dir in &main.varsdirs(fs)? {
        for name in fs.read_dir(dir)? {
            let path = in_directory(dir, &name);
            let Some(text) = fs.read_to_string(&path)? else {
                continue;
            };
            values.insert(name.clone(), first_line(&text));
            sources.insert(name, path);
        }
    }
    Ok((values, sources))
}

/// Expands `$name`, `${name}` and `\$` in a value. Unknown names stay as
/// written.
pub(crate) fn expand(input: &str, vars: &BTreeMap<String, String>) -> String {
    let mut out = String::new();
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\' && chars.peek() == Some(&'$') {
            chars.next();
            out.push('$');
            continue;
        }
        if c != '$' {
            out.push(c);
            continue;
        }
        if chars.peek() == Some(&'{') {
            chars.next();
            let mut name = String::new();
            let mut closed = false;
            for c in chars.by_ref() {
                if c == '}' {
                    closed = true;
                    break;
                }
                name.push(c);
            }
            match vars.get(&name) {
                Some(value) if closed => out.push_str(value),
                _ => {
                    out.push_str("${");
                    out.push_str(&name);
                    if closed {
                        out.push('}');
                    }
                }
            }
            continue;
        }
        let mut name = String::new();
        while let Some(&c) = chars.peek() {
            if c.is_ascii_alphanumeric() || c == '_' {
                name.push(c);
                chars.next();
            } else {
                break;
            }
        }
        if name.is_empty() {
            out.push('$');
            continue;
        }
        match vars.get(&name) {
            Some(value) => out.push_str(value),
            None => {
                out.push('$');
                out.push_str(&name);
            }
        }
    }
    out
}

// ------------------------------------------------------------ glob match

/// Matches an override section header against a repository id: `*` matches
/// any run of characters, `?` one character; everything else is literal.
pub(crate) fn glob_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    // Iterative glob with backtracking on `*`.
    let (mut pi, mut ti) = (0, 0);
    let (mut star_p, mut star_t) = (usize::MAX, 0);
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star_p = pi;
            star_t = ti;
            pi += 1;
        } else if star_p != usize::MAX {
            pi = star_p + 1;
            star_t += 1;
            ti = star_t;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

// ------------------------------------------------------------- the model

/// A value and the line that decided it; `None` when it comes from the
/// built-in defaults.
#[derive(Debug, Clone)]
pub(crate) struct Effective<T> {
    pub value: T,
    pub line: Option<Line>,
}

/// A repository definition that survived duplicate resolution, with its
/// effective (override-applied) values.
#[derive(Debug, Clone)]
pub(crate) struct Repo {
    /// The repository id.
    pub id: String,
    /// The section line of the winning definition.
    pub header: Line,
    /// Effective `enabled` (default true).
    pub enabled: Effective<bool>,
    /// Effective raw `baseurl`, before expansion (default empty).
    pub baseurl: Effective<String>,
    /// Effective `pkg_gpgcheck`; `None` inherits the main value.
    pub gpgcheck: Option<Effective<bool>>,
    /// Effective raw `gpgkey`, before expansion (default empty).
    pub gpgkey: Effective<String>,
    /// Effective `sslverify`; `None` inherits the main value.
    pub sslverify: Option<Effective<bool>>,
}

/// A duplicate definition that was dropped.
#[derive(Debug, Clone)]
pub(crate) struct Dropped {
    /// The repository id.
    pub id: String,
    /// The section line of the dropped definition.
    pub header: Line,
    /// The merged raw entries of the dropped definition.
    pub entries: Vec<(String, String, u32)>,
    /// The section line of the definition that won.
    pub winner: Line,
}

/// An override file that applies, in application order.
#[derive(Debug, Clone)]
pub(crate) struct OverrideFile {
    /// Its path inside the root.
    pub path: String,
    /// Its file name.
    pub name: String,
    /// Its parsed sections, same-named ones merged at the first.
    pub sections: Vec<IniSection>,
}

/// Everything the DNF checks read. The release, arch and variables are
/// filled in only for [`Need::Expanded`] and only when no file has a parse
/// error; otherwise they stay empty.
#[derive(Debug)]
pub(crate) struct Model {
    /// The effective `releasever`; empty when nothing tells it.
    pub release: String,
    /// The variables file `releasever` came from, when it did.
    pub release_vars_file: Option<String>,
    /// The effective `basearch`.
    pub basearch: Option<String>,
    /// The variables file `basearch` (or the `arch` it defaults to) came
    /// from, when either did.
    pub basearch_vars_file: Option<String>,
    /// The effective main configuration.
    pub main: MainConfig,
    /// The variables.
    pub vars: BTreeMap<String, String>,
    /// Surviving repository definitions.
    pub repos: Vec<Repo>,
    /// Dropped duplicates.
    pub dropped: Vec<Dropped>,
    /// Applying override files, in application order.
    pub override_files: Vec<OverrideFile>,
    /// `(path, line, kind)` of the first parse error of each repository or
    /// override file that has one.
    pub parse_errors: Vec<(String, u32, &'static str)>,
}

/// What a check needs from the model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Need {
    /// The files and their parse errors only (DNF-005): no variables file
    /// and no kernel arch is read.
    Files,
    /// Repositories with their variables expanded (DNF-001 to DNF-004).
    /// The variables are read only when no file has a parse error, since
    /// dnf then loads no repository and nothing is expanded.
    Expanded,
}

impl Model {
    /// Loads the model, or `Ok(None)` on a system that is not Fedora or a
    /// non-RHEL Fedora derivative. Only what `need` asks for is read, so a
    /// file one check never needs cannot make it fail.
    pub(crate) fn load(cx: &doctor_core::Context, need: Need) -> Result<Option<Model>, FsError> {
        let fs = &cx.fs;
        let Some(osr) = os_release::read(fs)? else {
            return Ok(None);
        };
        let platform = platform(&osr);
        if platform == Platform::Other {
            return Ok(None);
        }
        let main = MainConfig::load(fs)?;
        let mut parse_errors = main.parse_errors.clone();
        let mut repos = Vec::new();
        let mut dropped = Vec::new();
        let mut seen: BTreeMap<String, usize> = BTreeMap::new();
        for dir in &main.reposdirs(fs)? {
            for name in fs.read_dir(dir)? {
                if !name.ends_with(".repo") {
                    continue;
                }
                let path = in_directory(dir, &name);
                let Some(text) = fs.read_to_string(&path)? else {
                    continue;
                };
                let ini = parse_ini(&text);
                if let Some((line, kind)) = ini.error {
                    parse_errors.push((path.clone(), line, kind));
                }
                let mut by_id: BTreeMap<String, Vec<&IniSection>> = BTreeMap::new();
                let mut id_order: Vec<String> = Vec::new();
                for section in &ini.sections {
                    if !by_id.contains_key(&section.name) {
                        id_order.push(section.name.clone());
                    }
                    by_id.entry(section.name.clone()).or_default().push(section);
                }
                for id in id_order {
                    let sections = &by_id[&id];
                    let header = Line {
                        path: path.clone(),
                        line: sections[0].header_line,
                    };
                    let entries = merged_entries(sections.iter().copied());
                    match seen.get(&id) {
                        None => {
                            seen.insert(id.clone(), repos.len());
                            repos.push((id, header, entries));
                        }
                        Some(&winner) => dropped.push(Dropped {
                            id,
                            header,
                            entries,
                            winner: repos[winner].1.clone(),
                        }),
                    }
                }
            }
        }

        let override_files = load_overrides(fs, &mut parse_errors)?;

        let repos = repos
            .into_iter()
            .map(|(id, header, entries)| build_repo(id, header, entries, &override_files))
            .collect();

        let mut model = Model {
            release: String::new(),
            release_vars_file: None,
            basearch: None,
            basearch_vars_file: None,
            main,
            vars: BTreeMap::new(),
            repos,
            dropped,
            override_files,
            parse_errors,
        };
        if need == Need::Expanded && model.parse_errors.is_empty() {
            model.load_variables(fs, &osr)?;
        }
        Ok(Some(model))
    }

    /// Reads the variables directories and the kernel arch and settles the
    /// built-in variables; a variables file of the same name wins.
    fn load_variables(&mut self, fs: &RootFs, osr: &OsRelease) -> Result<(), FsError> {
        let (mut vars, sources) = load_vars(fs, &self.main)?;
        let release_vars_file = sources.get("releasever").cloned();
        // A release os-release cannot tell (no `VERSION_ID`) is empty, as
        // it is for dnf.
        let release = match &release_vars_file {
            Some(_) => vars.get("releasever").cloned(),
            None => detected_release(osr),
        }
        .unwrap_or_default();
        let machine = fs
            .read_to_string(KERNEL_ARCH_FILE)?
            .map(|text| text.trim().to_owned())
            .filter(|m| !m.is_empty());
        let arch = match sources.get("arch") {
            Some(_) => vars.get("arch").cloned(),
            None => machine,
        };
        let basearch_vars_file = sources
            .get("basearch")
            .or_else(|| sources.get("arch"))
            .cloned();
        let basearch = match sources.get("basearch") {
            Some(_) => vars.get("basearch").cloned(),
            None => arch.clone(),
        };
        vars.entry("releasever".to_owned())
            .or_insert_with(|| release.clone());
        vars.entry("basearch".to_owned())
            .or_insert_with(|| basearch.clone().unwrap_or_default());
        vars.entry("arch".to_owned())
            .or_insert_with(|| arch.clone().unwrap_or_default());
        vars.entry("releasever_major".to_owned()).or_default();
        vars.entry("releasever_minor".to_owned()).or_default();
        self.release = release;
        self.release_vars_file = release_vars_file;
        self.basearch = basearch;
        self.basearch_vars_file = basearch_vars_file;
        self.vars = vars;
        Ok(())
    }

    /// The expected chroot, `fedora-<release>-<arch>`.
    pub(crate) fn expected_chroot(&self) -> Option<String> {
        Some(format!(
            "fedora-{}-{}",
            self.release,
            self.basearch.as_ref()?
        ))
    }
}

/// Builds an effective repository from its winning definition and the
/// override files.
fn build_repo(
    id: String,
    header: Line,
    entries: Vec<(String, String, u32)>,
    override_files: &[OverrideFile],
) -> Repo {
    let mut enabled = Effective {
        value: true,
        line: None,
    };
    let mut baseurl = Effective {
        value: String::new(),
        line: None,
    };
    let mut gpgcheck: Option<Effective<bool>> = None;
    let mut gpgkey = Effective {
        value: String::new(),
        line: None,
    };
    let mut sslverify: Option<Effective<bool>> = None;
    // An invalid or empty boolean counts for nothing: in a repository file
    // the key stays unset (each key appears once there, holding its last
    // raw value), so `enabled` keeps its default and `pkg_gpgcheck`
    // inherits the main value; in an override the value from before stays.
    let mut apply = |key: &str, value: &str, line: Line| {
        match key {
            "enabled" => {
                if let Some(v) = parse_bool(value) {
                    enabled = Effective {
                        value: v,
                        line: Some(line),
                    }
                }
            }
            // String values are always valid; an empty one empties the
            // key, in a repository file and in an override alike.
            "baseurl" => {
                baseurl = Effective {
                    value: value.to_owned(),
                    line: Some(line),
                };
            }
            "gpgcheck" | "pkg_gpgcheck" => {
                if let Some(v) = parse_bool(value) {
                    gpgcheck = Some(Effective {
                        value: v,
                        line: Some(line),
                    })
                }
            }
            "gpgkey" => {
                gpgkey = Effective {
                    value: value.to_owned(),
                    line: Some(line),
                };
            }
            "sslverify" => {
                if let Some(v) = parse_bool(value) {
                    sslverify = Some(Effective {
                        value: v,
                        line: Some(line),
                    })
                }
            }
            _ => {}
        }
    };
    for (key, value, line) in &entries {
        apply(
            key,
            value,
            Line {
                path: header.path.clone(),
                line: *line,
            },
        );
    }
    for file in override_files {
        for section in &file.sections {
            if !glob_match(&section.name, &id) {
                continue;
            }
            // Sections are merged already: a key repeated under one name
            // keeps its last raw value before validity is judged, so an
            // invalid value at the end discards the whole assignment.
            for (key, value, line) in &section.entries {
                apply(
                    key,
                    value,
                    Line {
                        path: file.path.clone(),
                        line: *line,
                    },
                );
            }
        }
    }
    Repo {
        id,
        header,
        enabled,
        baseurl,
        gpgcheck,
        gpgkey,
        sslverify,
    }
}

/// Reads the override files of both directories in application order:
/// merged by file name across the directories (byte order), with a regular
/// file in `/etc` hiding the same-named one in `/usr/share`.
fn load_overrides(
    fs: &RootFs,
    parse_errors: &mut Vec<(String, u32, &'static str)>,
) -> Result<Vec<OverrideFile>, FsError> {
    let mut by_name: BTreeMap<String, String> = BTreeMap::new();
    for name in fs.read_dir(OVERRIDE_USR)? {
        if !name.ends_with(".repo") {
            continue;
        }
        let etc_path = format!("{OVERRIDE_ETC}/{name}");
        if fs.kind(&etc_path)? == FileKind::File {
            continue;
        }
        by_name.insert(name.clone(), format!("{OVERRIDE_USR}/{name}"));
    }
    for name in fs.read_dir(OVERRIDE_ETC)? {
        if !name.ends_with(".repo") {
            continue;
        }
        // A non-regular file (a link to /dev/null, say) neither applies nor
        // hides the same-named /usr/share file.
        let path = format!("{OVERRIDE_ETC}/{name}");
        if fs.kind(&path)? != FileKind::File {
            continue;
        }
        by_name.insert(name.clone(), path);
    }
    let mut files = Vec::new();
    for (name, path) in by_name {
        let Some(text) = fs.read_to_string(&path)? else {
            continue;
        };
        let ini = parse_ini(&text);
        if let Some((line, kind)) = ini.error {
            parse_errors.push((path.clone(), line, kind));
        }
        // Same-named sections merge at the first of them before anything
        // is applied; the skip-invalid rule then judges the merged values.
        files.push(OverrideFile {
            path,
            name,
            sections: merged_sections(&ini.sections),
        });
    }
    Ok(files)
}

// -------------------------------------------------- Regolith repositories

/// One Regolith `baseurl` item: the project and the chroot segment it
/// asks for.
#[derive(Debug, Clone)]
pub(crate) struct RegolithItem {
    /// The project name.
    pub project: String,
    /// The path segment after the project.
    pub chroot: String,
}

/// The parts of a URL with an authority, `scheme://[userinfo@]host[:port]
/// path[?query][#fragment]`, that the checks compare. The scheme, userinfo
/// and port are split off so that they never count as part of the host,
/// and then dropped: no check compares them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Url<'a> {
    /// The host, as written (compare it without regard to case).
    pub host: &'a str,
    /// The path, as written.
    pub path: &'a str,
    /// The query; `None` when absent or empty.
    pub query: Option<&'a str>,
    /// The fragment; `None` when absent or empty.
    pub fragment: Option<&'a str>,
}

impl<'a> Url<'a> {
    /// Splits a URL into its parts; `None` without a scheme, without an
    /// authority (`//`) or with an empty host.
    pub(crate) fn parse(text: &'a str) -> Option<Url<'a>> {
        let (scheme, rest) = text.split_once("://")?;
        let mut chars = scheme.chars();
        if !chars.next()?.is_ascii_alphabetic()
            || !chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
        {
            return None;
        }
        // The authority ends at the first `/`, `?` or `#`.
        let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
        let (authority, rest) = rest.split_at(end);
        // A bare `?` or `#` (an empty query or fragment) counts as absent.
        let (rest, fragment) = match rest.split_once('#') {
            Some((rest, fragment)) => (rest, Some(fragment).filter(|f| !f.is_empty())),
            None => (rest, None),
        };
        let (path, query) = match rest.split_once('?') {
            Some((path, query)) => (path, Some(query).filter(|q| !q.is_empty())),
            None => (rest, None),
        };
        // Userinfo runs to the last `@` of the authority.
        let host_port = authority
            .rsplit_once('@')
            .map_or(authority, |(_userinfo, host_port)| host_port);
        let host = if host_port.starts_with('[') {
            // A bracketed IPv6 literal; a port may follow the bracket.
            let close = host_port.find(']')?;
            let (host, after) = host_port.split_at(close + 1);
            if !after.is_empty() && !after.starts_with(':') {
                return None;
            }
            host
        } else {
            host_port
                .split_once(':')
                .map_or(host_port, |(host, _port)| host)
        };
        if host.is_empty() {
            return None;
        }
        Some(Url {
            host,
            path,
            query,
            fragment,
        })
    }
}

/// Whether a `baseurl` item is one of Regolith's, and if so its project
/// and chroot segment. The item is parsed as a URL: its host compares
/// without regard to case, and userinfo and a port play no part.
pub(crate) fn regolith_item(item: &str, copr: &Copr) -> Option<RegolithItem> {
    let url = Url::parse(item)?;
    for known in &copr.hosts {
        if !url.host.eq_ignore_ascii_case(&known.host) {
            continue;
        }
        let Some(after) = url.path.strip_prefix(known.prefix.as_str()) else {
            continue;
        };
        let (project, after) = after.split_once('/')?;
        copr.project(project)?;
        let chroot = after.split('/').next().unwrap_or("").to_owned();
        return Some(RegolithItem {
            project: project.to_owned(),
            chroot,
        });
    }
    None
}

impl Repo {
    /// The expanded `baseurl` items.
    pub(crate) fn baseurl_items(&self, vars: &BTreeMap<String, String>) -> Vec<String> {
        split_list(&expand(&self.baseurl.value, vars))
    }

    /// The Regolith items of the effective `baseurl`.
    pub(crate) fn regolith_items(
        &self,
        vars: &BTreeMap<String, String>,
        copr: &Copr,
    ) -> Vec<RegolithItem> {
        self.baseurl_items(vars)
            .iter()
            .filter_map(|item| regolith_item(item, copr))
            .collect()
    }
}
