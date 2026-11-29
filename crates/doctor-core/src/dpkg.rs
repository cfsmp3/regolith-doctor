//! The slice of dpkg's database the checks need: package names, their
//! status, version and architecture, from `/var/lib/dpkg/status`.

use crate::rootfs::{FsError, RootFs};

/// dpkg's status database.
pub const STATUS: &str = "/var/lib/dpkg/status";

/// One stanza of the status file.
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
}

impl Package {
    /// Whether the package is installed: the last word of `Status:` is
    /// `installed` (not `not-installed` or `half-installed`).
    pub fn is_installed(&self) -> bool {
        self.status
            .as_deref()
            .and_then(|s| s.split_whitespace().last())
            == Some("installed")
    }
}

/// Parses the status file. Stanzas are separated by blank lines, field
/// names ignore case, and continuation lines (starting with whitespace)
/// belong to the field before them. Stanzas without `Package:` are left out.
pub fn parse_status(text: &str) -> Vec<Package> {
    #[derive(Default)]
    struct Stanza {
        name: Option<(String, u32)>,
        status: Option<String>,
        architecture: Option<String>,
        version: Option<String>,
    }
    fn finish(stanza: Stanza, out: &mut Vec<Package>) {
        if let Some((name, line)) = stanza.name {
            out.push(Package {
                name,
                line,
                status: stanza.status,
                architecture: stanza.architecture,
                version: stanza.version,
            });
        }
    }
    let mut packages = Vec::new();
    let mut stanza = Stanza::default();
    for (index, raw) in text.lines().enumerate() {
        let line = u32::try_from(index + 1).unwrap_or(u32::MAX);
        if raw.trim().is_empty() {
            finish(std::mem::take(&mut stanza), &mut packages);
            continue;
        }
        if raw.starts_with([' ', '\t']) {
            continue;
        }
        let Some((name, value)) = raw.split_once(':') else {
            continue;
        };
        let value = value.trim().to_owned();
        match name.trim().to_ascii_lowercase().as_str() {
            "package" if stanza.name.is_none() => stanza.name = Some((value, line)),
            "status" => stanza.status = Some(value),
            "architecture" => stanza.architecture = Some(value),
            "version" => stanza.version = Some(value),
            _ => {}
        }
    }
    finish(stanza, &mut packages);
    packages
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

#[cfg(test)]
mod tests {
    use super::*;

    const STATUS_TEXT: &str = "\
Package: regolith-desktop
Status: deinstall ok config-files
Architecture: amd64

Package: dpkg
Essential: yes
Status: install ok installed
Description: Debian package management system
 This package provides the low-level infrastructure.
 .
 Package: not-a-field
Architecture: arm64

package: regolith-session-flashback
STATUS: install ok installed

Package: ghost
Status: purge ok not-installed

Package: apt
Version: 3.0.3
Status: install ok installed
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
                ("dpkg", 5, true),
                ("regolith-session-flashback", 14, true),
                ("ghost", 17, false),
                ("apt", 20, true),
            ]
        );
        assert_eq!(native_architecture(&packages), Some("arm64"));
        assert_eq!(installed_version(&packages, "apt"), Some("3.0.3"));
        assert_eq!(installed_version(&packages, "regolith-desktop"), None);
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
}
