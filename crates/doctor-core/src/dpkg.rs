//! dpkg's database under the root: the status file (also the syntax of
//! apt's `Packages` lists), the per-package file lists and md5sums under
//! `/var/lib/dpkg/info/`, diversions and the alternatives system, and
//! dpkg's path filters ([`filter`]).

use std::collections::BTreeMap;

use crate::relation::{self, Alternative, Group};
use crate::rootfs::{FsError, RootFs};
use crate::version::Version;

pub mod filter;

/// dpkg's status database.
pub const STATUS: &str = "/var/lib/dpkg/status";
/// Per-package files: `<package>[:<arch>].list`, `.md5sums` and others.
pub const INFO_DIR: &str = "/var/lib/dpkg/info";
/// The diversions database.
pub const DIVERSIONS: &str = "/var/lib/dpkg/diversions";
/// The alternatives administrative directory.
pub const ALTERNATIVES_ADMIN: &str = "/var/lib/dpkg/alternatives";
/// The directory of the links that select each alternative.
pub const ALTERNATIVES_LINKS: &str = "/etc/alternatives";

/// One stanza of the status file or of a `Packages` list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Package {
    /// `Package:`.
    pub name: String,
    /// 1-based line of the `Package:` field.
    pub line: u32,
    /// `Status:`, such as `install ok installed`.
    pub status: Option<String>,
    /// `Architecture:`.
    pub architecture: Option<String>,
    /// `Version:`.
    pub version: Option<String>,
    /// Every field's value, keyed by its lower-cased name: the text after
    /// the colon, then one line per continuation line, each trimmed. A
    /// field given twice keeps its last value.
    fields: BTreeMap<String, String>,
    /// The package's files, for a package that rpm recorded: dpkg keeps
    /// them in `<package>.list` instead.
    files: Option<Vec<String>>,
}

/// One entry of a stanza's `Conffiles:` field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conffile {
    /// Absolute path.
    pub path: String,
    /// MD5 recorded when the file was installed, or `newconffile`.
    pub hash: String,
    /// Marked `obsolete`: the package no longer ships it, or another
    /// package took it over.
    pub obsolete: bool,
    /// Marked `remove-on-upgrade`.
    pub remove_on_upgrade: bool,
}

impl Conffile {
    /// Whether the entry is compared with the disk: it carries no marker
    /// and a real hash.
    pub fn is_checked(&self) -> bool {
        !self.obsolete && !self.remove_on_upgrade && self.hash != "newconffile"
    }
}

/// One line of a `Conffiles:` field, read from its end as dpkg does: an
/// optional `remove-on-upgrade` marker, then an optional `obsolete` one, then
/// the hash; everything before is the path, spaces included.
fn parse_conffile(line: &str) -> Option<Conffile> {
    fn last_word(text: &str) -> Option<(&str, &str)> {
        let (rest, word) = text.trim_end().rsplit_once(' ')?;
        Some((rest.trim_end(), word))
    }
    let (mut rest, mut word) = last_word(line)?;
    let remove_on_upgrade = word == "remove-on-upgrade";
    if remove_on_upgrade {
        (rest, word) = last_word(rest)?;
    }
    let obsolete = word == "obsolete";
    if obsolete {
        (rest, word) = last_word(rest)?;
    }
    let path = rest.trim_start();
    path.starts_with('/').then(|| Conffile {
        path: path.to_owned(),
        hash: word.to_owned(),
        obsolete,
        remove_on_upgrade,
    })
}

impl Package {
    /// An installed package that rpm recorded, in the shape of a status
    /// stanza: `Status: install ok installed`, `Version:` the
    /// `[epoch:]version-release`, `Architecture:` rpm's, `Provides:` what
    /// the package provides by name (with the version of an `=` provide),
    /// and the files rpm put on disk. Its `line` is 0: it has no line in a
    /// status file.
    pub fn from_rpm(package: &crate::rpmdb::RpmPackage) -> Package {
        let provides: Vec<String> = package
            .provides
            .iter()
            // rpm's rich names (`config(x)`, `libc.so.6()(64bit)`) have no dpkg spelling
            .filter(|(name, _)| !name.is_empty() && !name.contains(['(', ' ', ',', '|']))
            .map(|(name, version)| match version {
                Some(v) => format!("{name} (= {v})"),
                None => name.clone(),
            })
            .collect();
        let mut fields = BTreeMap::new();
        fields.insert("package".to_owned(), package.name.clone());
        fields.insert("status".to_owned(), "install ok installed".to_owned());
        fields.insert("version".to_owned(), package.evr());
        if let Some(arch) = &package.arch {
            fields.insert("architecture".to_owned(), arch.clone());
        }
        if !provides.is_empty() {
            fields.insert("provides".to_owned(), provides.join(", "));
        }
        Package {
            name: package.name.clone(),
            line: 0,
            status: Some("install ok installed".to_owned()),
            architecture: package.arch.clone(),
            version: Some(package.evr()),
            fields,
            files: Some(package.files.clone()),
        }
    }

    /// A field's value; `name` ignores case.
    pub fn field(&self, name: &str) -> Option<&str> {
        self.fields
            .get(&name.to_ascii_lowercase())
            .map(String::as_str)
    }

    /// The three parts of `Status:` (wanted, error flag, state), when it
    /// has exactly three words.
    fn status_parts(&self) -> Option<[&str; 3]> {
        let mut words = self.status.as_deref()?.split_whitespace();
        let parts = [words.next()?, words.next()?, words.next()?];
        words.next().is_none().then_some(parts)
    }

    /// Whether the package is installed: the last word of `Status:` is
    /// `installed` (not `not-installed` or `half-installed`).
    pub fn is_installed(&self) -> bool {
        self.status
            .as_deref()
            .and_then(|s| s.split_whitespace().last())
            == Some("installed")
    }

    /// Whether the package is on the system, as apt counts it: its state is
    /// `installed`, or one an interrupted or pending dpkg run leaves
    /// (`unpacked`, `half-configured`, `half-installed`, `triggers-awaited`,
    /// `triggers-pending`). `not-installed` and `config-files` are not.
    pub fn is_present(&self) -> bool {
        self.status_parts().is_some_and(|[_, _, state]| {
            matches!(
                state,
                "installed"
                    | "unpacked"
                    | "half-configured"
                    | "half-installed"
                    | "triggers-awaited"
                    | "triggers-pending"
            )
        })
    }

    /// Whether the package was removed with its conffiles left behind:
    /// state `config-files`.
    pub fn is_config_files(&self) -> bool {
        self.status_parts()
            .is_some_and(|[_, _, state]| state == "config-files")
    }

    /// Whether the package is held: the wanted part of `Status:` is `hold`.
    pub fn is_held(&self) -> bool {
        self.status_parts()
            .is_some_and(|[want, _, _]| want == "hold")
    }

    /// The version dpkg records for the package: `Config-Version:` for a
    /// `config-files` stanza, `Version:` otherwise.
    pub fn recorded_version(&self) -> Option<&str> {
        if self.is_config_files() {
            self.field("Config-Version")
        } else {
            self.version.as_deref()
        }
        .filter(|v| !v.is_empty())
    }

    /// `Version:` as a Debian version; `None` when it is absent or not
    /// valid, in which case the version is unknown.
    pub fn parsed_version(&self) -> Option<Version> {
        Version::parse(self.version.as_deref()?).ok()
    }

    /// A dependency field such as `Depends` or `Conflicts`, parsed.
    pub fn relations(&self, field: &str) -> Vec<Group> {
        self.field(field).map(relation::parse).unwrap_or_default()
    }

    /// `Provides:`, parsed.
    pub fn provides(&self) -> Vec<Alternative> {
        self.field("Provides")
            .map(relation::parse_flat)
            .unwrap_or_default()
    }

    /// Whether a yes/no field such as `Essential` reads `yes`.
    pub fn is_yes(&self, field: &str) -> bool {
        self.field(field)
            .is_some_and(|v| v.eq_ignore_ascii_case("yes"))
    }

    /// The `Conffiles:` entries: ` <path> <md5> [obsolete|remove-on-upgrade]`
    /// lines. Like dpkg, the markers and the hash are taken from the end of
    /// the line, so a path may contain spaces. Lines that do not have that
    /// shape are left out.
    pub fn conffiles(&self) -> Vec<Conffile> {
        let Some(field) = self.field("Conffiles") else {
            return Vec::new();
        };
        field.lines().filter_map(parse_conffile).collect()
    }

    /// Path of one of the package's files under [`INFO_DIR`], such as
    /// `list` or `md5sums`. A `Multi-Arch: same` package's files carry its
    /// architecture: `<package>:<arch>.<kind>`.
    pub fn info_file(&self, kind: &str) -> String {
        let same = self
            .field("Multi-Arch")
            .is_some_and(|m| m.eq_ignore_ascii_case("same"));
        match self.architecture.as_deref() {
            Some(arch) if same && !arch.is_empty() => {
                format!("{INFO_DIR}/{}:{arch}.{kind}", self.name)
            }
            _ => format!("{INFO_DIR}/{}.{kind}", self.name),
        }
    }
}

/// Parses the status file, or any file in the same syntax (apt's
/// `Packages` lists, `extended_states`). Stanzas are separated by blank
/// lines, field names ignore case, and continuation lines (starting with
/// whitespace) belong to the field before them. Stanzas without `Package:`
/// are left out.
pub fn parse_status(text: &str) -> Vec<Package> {
    stanzas(text).collect()
}

/// The stanzas of [`parse_status`] one at a time, so that a large file
/// such as a distribution's `Packages` list is never held parsed as a
/// whole.
pub fn stanzas(text: &str) -> impl Iterator<Item = Package> + '_ {
    #[derive(Default)]
    struct Stanza {
        name: Option<(String, u32)>,
        fields: BTreeMap<String, String>,
        /// The field continuation lines are appended to.
        last: Option<String>,
    }
    fn finish(stanza: Stanza) -> Option<Package> {
        let (name, line) = stanza.name?;
        let value = |key: &str| stanza.fields.get(key).cloned();
        Some(Package {
            name,
            line,
            status: value("status"),
            architecture: value("architecture"),
            version: value("version"),
            fields: stanza.fields,
            files: None,
        })
    }
    let mut lines = text.lines().enumerate();
    let mut stanza = Stanza::default();
    let mut done = false;
    std::iter::from_fn(move || {
        while !done {
            let Some((index, raw)) = lines.next() else {
                done = true;
                return finish(std::mem::take(&mut stanza));
            };
            let line = u32::try_from(index + 1).unwrap_or(u32::MAX);
            if raw.trim().is_empty() {
                if let Some(package) = finish(std::mem::take(&mut stanza)) {
                    return Some(package);
                }
                continue;
            }
            if raw.starts_with([' ', '\t']) {
                if let Some(value) = stanza.last.as_ref().and_then(|k| stanza.fields.get_mut(k)) {
                    value.push('\n');
                    value.push_str(raw.trim());
                }
                continue;
            }
            let Some((name, value)) = raw.split_once(':') else {
                stanza.last = None;
                continue;
            };
            let key = name.trim().to_ascii_lowercase();
            let value = value.trim().to_owned();
            if key == "package" && stanza.name.is_none() {
                stanza.name = Some((value.clone(), line));
            }
            stanza.fields.insert(key.clone(), value);
            stanza.last = Some(key);
        }
        None
    })
}

/// Reads the status file; `None` when it is absent.
pub fn read_status(fs: &RootFs) -> Result<Option<Vec<Package>>, FsError> {
    Ok(fs.read_to_string(STATUS)?.map(|text| parse_status(&text)))
}

/// The machine's native architecture: the `Architecture:` of the installed
/// `dpkg` package.
pub fn native_architecture(packages: &[Package]) -> Option<&str> {
    packages
        .iter()
        .find(|p| p.name == "dpkg" && p.is_installed())
        .and_then(|p| p.architecture.as_deref())
        .filter(|a| !a.is_empty())
}

/// The `Version:` of the installed package `name`, when there is one.
pub fn installed_version<'a>(packages: &'a [Package], name: &str) -> Option<&'a str> {
    packages
        .iter()
        .find(|p| p.name == name && p.is_installed())
        .and_then(|p| p.version.as_deref())
        .filter(|v| !v.is_empty())
}

/// `(major, minor)` of a Debian version such as `3.0.3`, `1:2.8.4ubuntu1`
/// or `3.1~rc1-1`: the epoch is dropped and the first two runs of digits of
/// the upstream version are read. `None` when they cannot be told.
pub fn major_minor(version: &str) -> Option<(u32, u32)> {
    let upstream = version.split_once(':').map_or(version, |(_, v)| v);
    let mut numbers = upstream.split('.').map(|part| {
        let digits: String = part.chars().take_while(char::is_ascii_digit).collect();
        digits.parse::<u32>().ok()
    });
    let major = numbers.next()??;
    // The minor part is optional only when the major part ends the version.
    let minor = match numbers.next() {
        Some(minor) => minor?,
        None if upstream.bytes().all(|b| b.is_ascii_digit()) => 0,
        None => return None,
    };
    Some((major, minor))
}

/// Reads a package's file list (`.list`): one absolute path per line,
/// directories included. `None` when the file is absent. For a package
/// rpm recorded ([`Package::from_rpm`]), the files rpm lists.
pub fn read_file_list(fs: &RootFs, package: &Package) -> Result<Option<Vec<String>>, FsError> {
    if let Some(files) = &package.files {
        return Ok(Some(files.clone()));
    }
    Ok(fs.read_to_string(package.info_file("list"))?.map(|text| {
        text.lines()
            .filter(|line| line.starts_with('/'))
            .map(str::to_owned)
            .collect()
    }))
}

/// One line of a package's `.md5sums` file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Md5sum {
    /// The recorded MD5, in hexadecimal.
    pub hash: String,
    /// The file, as an absolute path.
    pub path: String,
}

/// Parses an `.md5sums` file: lines of an MD5 hash, two spaces and a path
/// without its leading slash.
pub fn parse_md5sums(text: &str) -> Vec<Md5sum> {
    text.lines()
        .filter_map(|line| {
            let (hash, path) = line.split_once(char::is_whitespace)?;
            let path = path.trim_start();
            if hash.len() != 32 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) || path.is_empty() {
                return None;
            }
            Some(Md5sum {
                hash: hash.to_ascii_lowercase(),
                path: format!("/{}", path.trim_start_matches('/')),
            })
        })
        .collect()
}

/// Reads a package's `.md5sums`; `None` when it is absent.
pub fn read_md5sums(fs: &RootFs, package: &Package) -> Result<Option<Vec<Md5sum>>, FsError> {
    Ok(fs
        .read_to_string(package.info_file("md5sums"))?
        .map(|text| parse_md5sums(&text)))
}

/// One diversion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diversion {
    /// The diverted path.
    pub path: String,
    /// Where other packages' copies of it go.
    pub divert_to: String,
    /// The diverting package; `None` for a local diversion.
    pub by: Option<String>,
}

/// The diversions database, by diverted path.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Diversions {
    by_path: BTreeMap<String, Diversion>,
}

impl Diversions {
    /// Parses `/var/lib/dpkg/diversions`: groups of three lines, the
    /// diverted path, the path it is diverted to and the diverting package
    /// (`:` for a local diversion). An incomplete last group is left out.
    pub fn parse(text: &str) -> Diversions {
        let lines: Vec<&str> = text.lines().collect();
        let by_path = lines
            .chunks_exact(3)
            .map(|group| {
                let by = (group[2] != ":").then(|| group[2].to_owned());
                let diversion = Diversion {
                    path: group[0].to_owned(),
                    divert_to: group[1].to_owned(),
                    by,
                };
                (diversion.path.clone(), diversion)
            })
            .collect();
        Diversions { by_path }
    }

    /// Where `owner`'s copy of `path` is on disk: the diverted-to path when
    /// a diversion stands and `owner` is not the package doing it (a local
    /// diversion redirects every package), else the path itself.
    pub fn locate<'a>(&'a self, path: &'a str, owner: &str) -> &'a str {
        match self.by_path.get(path) {
            Some(d) if d.by.as_deref() != Some(owner) => &d.divert_to,
            _ => path,
        }
    }
}

/// Reads the diversions database; empty when it is absent.
pub fn read_diversions(fs: &RootFs) -> Result<Diversions, FsError> {
    Ok(fs
        .read_to_string(DIVERSIONS)?
        .map(|text| Diversions::parse(&text))
        .unwrap_or_default())
}

/// One registered alternative of a link group.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    /// The alternative's path.
    pub path: String,
    /// Its priority, as written.
    pub priority: String,
    /// Its slave paths, one per slave link of the group (empty lines when
    /// it provides none).
    pub slaves: Vec<String>,
}

/// An alternatives administrative file, `/var/lib/dpkg/alternatives/<name>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Alternatives {
    /// `auto` or `manual`.
    pub mode: String,
    /// The master link, such as `/usr/bin/x-terminal-emulator`.
    pub link: String,
    /// Slave names and links.
    pub slaves: Vec<(String, String)>,
    /// The registered alternatives.
    pub choices: Vec<Choice>,
}

impl Alternatives {
    /// Parses the layout update-alternatives(1) writes: the mode, the
    /// master link, slave name and link pairs up to a blank line, then for
    /// each alternative its path, its priority and one slave path per
    /// slave; a blank line ends the file. `None` when the header is
    /// incomplete. An incomplete last alternative is left out.
    pub fn parse(text: &str) -> Option<Alternatives> {
        let mut lines = text.lines();
        let mode = lines.next()?.to_owned();
        let link = lines.next()?.to_owned();
        let mut slaves = Vec::new();
        loop {
            let name = lines.next()?;
            if name.is_empty() {
                break;
            }
            slaves.push((name.to_owned(), lines.next()?.to_owned()));
        }
        let mut choices = Vec::new();
        while let Some(path) = lines.next().filter(|p| !p.is_empty()) {
            let Some(priority) = lines.next() else { break };
            let slave_paths: Vec<String> = lines
                .by_ref()
                .take(slaves.len())
                .map(str::to_owned)
                .collect();
            if slave_paths.len() < slaves.len() {
                break;
            }
            choices.push(Choice {
                path: path.to_owned(),
                priority: priority.to_owned(),
                slaves: slave_paths,
            });
        }
        Some(Alternatives {
            mode,
            link,
            slaves,
            choices,
        })
    }

    /// Whether `target` (where the selecting link resolves) is where one
    /// of the registered alternatives resolves, or is literally one of
    /// them.
    pub fn registers(&self, fs: &RootFs, target: &std::path::Path) -> Result<bool, FsError> {
        use std::path::{Component, Path};
        for choice in &self.choices {
            let path = Path::new(&choice.path);
            if path == target {
                return Ok(true);
            }
            let checkable =
                path.is_absolute() && !path.components().any(|c| c == Component::ParentDir);
            if checkable && fs.canonical(path)?.as_deref() == Some(target) {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

/// Reads the administrative file of a link group; `None` when it is
/// absent or has no complete header.
pub fn read_alternatives(fs: &RootFs, name: &str) -> Result<Option<Alternatives>, FsError> {
    Ok(fs
        .read_to_string(format!("{ALTERNATIVES_ADMIN}/{name}"))?
        .as_deref()
        .and_then(Alternatives::parse))
}

/// The selected alternative, when its link resolves and its registry,
/// when present, agrees with the link.
pub fn alternative_target(fs: &RootFs, name: &str) -> Result<Option<std::path::PathBuf>, FsError> {
    let Some(target) = fs.canonical(format!("/etc/alternatives/{name}"))? else {
        return Ok(None);
    };
    if let Some(admin) = read_alternatives(fs, name)? {
        if !admin.registers(fs, &target)? {
            return Ok(None);
        }
    }
    Ok(Some(target))
}

#[cfg(test)]
mod tests {
    use super::*;

    const STATUS_TEXT: &str = "\
Package: regolith-desktop
Status: deinstall ok config-files
Architecture: amd64
Config-Version: 4.11.0-1regolith-resolute
Conffiles:
 /etc/regolith/version 0123456789abcdef0123456789abcdef
 /etc/regolith/old 0123456789abcdef0123456789abcdef obsolete
 /etc/regolith/with space 0123456789abcdef0123456789abcdef
 /etc/regolith/gone 0123456789abcdef0123456789abcdef obsolete remove-on-upgrade
 not-absolute 0123456789abcdef0123456789abcdef
 /etc/regolith/no-hash

Package: dpkg
Essential: yes
Status: install ok installed
Description: Debian package management system
 This package provides the low-level infrastructure.
 .
 Package: not-a-field
Architecture: arm64

package: regolith-session-flashback
STATUS: hold ok installed
Version: 1.3.1-1-1regolith-resolute
Depends: regolith-session-common (= 1.3.1-1-1regolith-resolute),
 x-terminal-emulator
Provides: regolith-desktop-session

Package: ghost
Status: purge ok not-installed

Package: apt
Version: 3.0.3
Status: install ok installed

Package: libfoo1
Status: install ok installed
Multi-Arch: same
Architecture: arm64
Version: 1..2-
";

    #[test]
    fn parses_stanzas_with_continuations() {
        let packages = parse_status(STATUS_TEXT);
        let names: Vec<(&str, u32, bool)> = packages
            .iter()
            .map(|p| (p.name.as_str(), p.line, p.is_installed()))
            .collect();
        assert_eq!(
            names,
            [
                ("regolith-desktop", 1, false),
                ("dpkg", 13, true),
                ("regolith-session-flashback", 22, true),
                ("ghost", 29, false),
                ("apt", 32, true),
                ("libfoo1", 36, true),
            ]
        );
        assert_eq!(native_architecture(&packages), Some("arm64"));
        assert_eq!(installed_version(&packages, "apt"), Some("3.0.3"));
        assert_eq!(installed_version(&packages, "regolith-desktop"), None);
    }

    #[test]
    fn status_parts_versions_and_fields() {
        let packages = parse_status(STATUS_TEXT);
        let [desktop, dpkg, flashback, ghost, apt, libfoo]: &[Package; 6] =
            packages.as_slice().try_into().unwrap();
        assert!(desktop.is_config_files() && !desktop.is_held());
        assert_eq!(
            desktop.recorded_version(),
            Some("4.11.0-1regolith-resolute")
        );
        assert!(flashback.is_held() && !flashback.is_config_files());
        assert!(!ghost.is_held() && !ghost.is_config_files());
        assert!(dpkg.is_present() && flashback.is_present());
        assert!(!desktop.is_present() && !ghost.is_present());
        for (state, present) in [
            ("unpacked", true),
            ("half-configured", true),
            ("half-installed", true),
            ("triggers-awaited", true),
            ("triggers-pending", true),
            ("not-installed", false),
            ("config-files", false),
            ("bogus", false),
        ] {
            let text = format!("Package: p\nStatus: install ok {state}\n");
            assert_eq!(parse_status(&text)[0].is_present(), present, "{state}");
        }
        assert!(dpkg.is_yes("essential") && !dpkg.is_yes("Protected"));
        assert_eq!(apt.parsed_version().unwrap().to_string(), "3.0.3");
        assert_eq!(libfoo.recorded_version(), Some("1..2-"));
        assert!(libfoo.parsed_version().is_none());
        let depends = flashback.relations("depends");
        assert_eq!(depends.len(), 2);
        assert_eq!(depends[1][0].name, "x-terminal-emulator");
        assert_eq!(flashback.provides()[0].name, "regolith-desktop-session");
        let conffile = |path: &str, obsolete, remove_on_upgrade| Conffile {
            path: path.into(),
            hash: "0123456789abcdef0123456789abcdef".into(),
            obsolete,
            remove_on_upgrade,
        };
        assert_eq!(
            desktop.conffiles(),
            [
                conffile("/etc/regolith/version", false, false),
                conffile("/etc/regolith/old", true, false),
                conffile("/etc/regolith/with space", false, false),
                conffile("/etc/regolith/gone", true, true),
            ]
        );
        let checked: Vec<bool> = desktop
            .conffiles()
            .iter()
            .map(Conffile::is_checked)
            .collect();
        assert_eq!(checked, [true, false, true, false]);
        assert_eq!(apt.info_file("list"), "/var/lib/dpkg/info/apt.list");
        assert_eq!(
            libfoo.info_file("md5sums"),
            "/var/lib/dpkg/info/libfoo1:arm64.md5sums"
        );
    }

    #[test]
    fn versions_give_major_and_minor() {
        assert_eq!(major_minor("3.0.3"), Some((3, 0)));
        assert_eq!(major_minor("2.8.4ubuntu1"), Some((2, 8)));
        assert_eq!(major_minor("1:3.2.1-1"), Some((3, 2)));
        assert_eq!(major_minor("3.1~rc1"), Some((3, 1)));
        assert_eq!(major_minor("3"), Some((3, 0)));
        assert_eq!(major_minor("3~beta"), None);
        assert_eq!(major_minor("x.y"), None);
        assert_eq!(major_minor(""), None);
    }

    #[test]
    fn no_installed_dpkg_means_no_native_architecture() {
        assert_eq!(
            native_architecture(&parse_status(
                "Package: dpkg\nStatus: deinstall ok config-files\nArchitecture: amd64\n"
            )),
            None
        );
    }

    #[test]
    fn md5sums_lines() {
        assert_eq!(
            parse_md5sums(
                "d41d8cd98f00b204e9800998ecf8427e  usr/share/regolith/a file\nnot a line\nD41D8CD98F00B204E9800998ECF8427E  /etc/x\n"
            ),
            [
                Md5sum {
                    hash: "d41d8cd98f00b204e9800998ecf8427e".into(),
                    path: "/usr/share/regolith/a file".into(),
                },
                Md5sum {
                    hash: "d41d8cd98f00b204e9800998ecf8427e".into(),
                    path: "/etc/x".into(),
                },
            ]
        );
    }

    #[test]
    fn diversions_redirect_other_packages() {
        let diversions = Diversions::parse(
            "/usr/bin/divtool\n/usr/bin/divtool.distrib\ndivtool\n/usr/bin/local1\n/usr/bin/local1.hold\n:\n/incomplete\n",
        );
        assert_eq!(
            diversions.locate("/usr/bin/divtool", "divuser"),
            "/usr/bin/divtool.distrib"
        );
        assert_eq!(
            diversions.locate("/usr/bin/divtool", "divtool"),
            "/usr/bin/divtool"
        );
        assert_eq!(
            diversions.locate("/usr/bin/local1", "local1"),
            "/usr/bin/local1.hold"
        );
        assert_eq!(diversions.locate("/usr/bin/other", "x"), "/usr/bin/other");
        assert!(!diversions.by_path.contains_key("/incomplete"));
    }

    #[test]
    fn alternatives_files() {
        // As update-alternatives 1.23 writes it.
        let text = "auto\n/usr/bin/awk\nawk.1.gz\n/usr/share/man/man1/awk.1.gz\nnawk\n/usr/bin/nawk\n\n/usr/bin/mawk\n5\n/usr/share/man/man1/mawk.1.gz\n/usr/bin/mawk\n/usr/bin/gawk\n10\n\n\n\n";
        let alternatives = Alternatives::parse(text).unwrap();
        assert_eq!(alternatives.mode, "auto");
        assert_eq!(alternatives.link, "/usr/bin/awk");
        assert_eq!(alternatives.slaves.len(), 2);
        let paths: Vec<&str> = alternatives
            .choices
            .iter()
            .map(|c| c.path.as_str())
            .collect();
        assert_eq!(paths, ["/usr/bin/mawk", "/usr/bin/gawk"]);
        assert_eq!(alternatives.choices[1].slaves, ["", ""]);
        assert!(Alternatives::parse("manual\n").is_none());
        // An alternative cut short of its slave paths is left out.
        let cut = "auto\n/usr/bin/awk\nnawk\n/usr/bin/nawk\n\n/usr/bin/mawk\n5\n/usr/bin/mawk\n/usr/bin/gawk\n10\n";
        let alternatives = Alternatives::parse(cut).unwrap();
        let paths: Vec<&str> = alternatives
            .choices
            .iter()
            .map(|c| c.path.as_str())
            .collect();
        assert_eq!(paths, ["/usr/bin/mawk"]);
    }

    #[test]
    fn lines_without_a_field_name_and_their_continuations_are_passed_over() {
        // Blank lines before and between stanzas separate nothing.
        let text = "\n\nPackage: a\nnot a field\n continued\nVersion: 1\n\n\n";
        let packages = parse_status(text);
        assert_eq!(packages.len(), 1);
        assert_eq!(packages[0].fields.len(), 2);
        assert_eq!(packages[0].fields["version"], "1");
    }

    #[test]
    fn rpm_packages_without_an_architecture_or_plain_provides() {
        // The pseudo-package of an imported signing key.
        let key = crate::rpmdb::RpmPackage {
            name: "gpg-pubkey".into(),
            epoch: None,
            version: "e99d6ad1".into(),
            release: "64d2612c".into(),
            arch: None,
            vendor: None,
            source_rpm: None,
            install_time: None,
            provides: vec![
                (
                    "gpg(Fedora (44) <fedora-44-primary@fedoraproject.org>)".into(),
                    None,
                ),
                (String::new(), None),
            ],
            requires: Vec::new(),
            recommends: Vec::new(),
            supplements: Vec::new(),
            files: Vec::new(),
            dependencies: Default::default(),
        };
        let stanza = Package::from_rpm(&key);
        assert_eq!(stanza.architecture, None);
        assert!(!stanza.fields.contains_key("architecture"));
        assert!(!stanza.fields.contains_key("provides"));
        assert_eq!(stanza.version.as_deref(), Some("e99d6ad1-64d2612c"));
    }
}
