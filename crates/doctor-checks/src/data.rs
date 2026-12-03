//! Data tables from the repository's `data/` directory, compiled into the
//! binary so the doctor works offline and needs no installed data files.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use doctor_core::relation::Relation;
use doctor_core::version::Version;
use serde::Deserialize;

/// `data/platforms.toml`: distributions and architectures Regolith supports.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Platforms {
    /// Supported `os-release` IDs.
    pub distributions: Vec<String>,
    /// Supported architectures.
    pub architectures: Vec<Architecture>,
}

/// One supported architecture.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Architecture {
    /// Kernel machine name, such as `x86_64`.
    pub kernel: String,
    /// Debian architecture name, such as `amd64`.
    pub debian: String,
}

const PLATFORMS_TOML: &str = include_str!("../../../data/platforms.toml");

/// The parsed platforms table.
pub fn platforms() -> &'static Platforms {
    static TABLE: LazyLock<Platforms> = LazyLock::new(|| {
        toml::from_str(PLATFORMS_TOML).expect("data/platforms.toml is valid (checked by tests)")
    });
    &TABLE
}

/// `data/archive.toml`: the Regolith archive, its contents and the
/// retired endpoints.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Archive {
    /// Host of the archive Regolith serves today.
    pub current_host: String,
    /// Families, the first path part of the archive.
    pub families: Vec<String>,
    /// Channels, the second path part.
    pub channels: Vec<String>,
    /// Architectures every dist builds.
    pub architectures: Vec<String>,
    /// Retired domains; their subdomains are retired too.
    pub retired_domains: Vec<String>,
    /// Start of a retired S3 bucket host.
    pub s3_prefix: String,
    /// Domain the S3 endpoints are under (`s3.` or `s3.<region>.` before it).
    pub s3_domain: String,
    /// Launchpad PPA hosts.
    pub launchpad_hosts: Vec<String>,
    /// Path prefixes of Regolith's PPAs on those hosts.
    pub launchpad_paths: Vec<String>,
    /// family → channel → codename → series components besides `main`.
    pub suites: BTreeMap<String, BTreeMap<String, BTreeMap<String, Vec<String>>>>,
}

impl Archive {
    /// The series components of a dist, or `None` when the archive has no
    /// such family, channel and codename.
    pub fn series(&self, family: &str, channel: &str, codename: &str) -> Option<&[String]> {
        self.suites
            .get(family)?
            .get(channel)?
            .get(codename)
            .map(Vec::as_slice)
    }

    /// Whether the archive has this component in this dist.
    pub fn has_component(
        &self,
        family: &str,
        channel: &str,
        codename: &str,
        component: &str,
    ) -> bool {
        self.series(family, channel, codename)
            .is_some_and(|series| component == "main" || series.iter().any(|s| s == component))
    }

    /// The newest series of a dist, which `main` tracks on stable.
    pub fn newest_series(&self, family: &str, channel: &str, codename: &str) -> Option<&str> {
        self.series(family, channel, codename)?
            .iter()
            .max_by_key(|s| series_number(s))
            .map(String::as_str)
    }
}

/// `(major, minor)` of a series such as `v3.5` or `3.5`; `None` when the
/// text is not a series.
pub fn series_number(text: &str) -> Option<(u32, u32)> {
    let text = text.strip_prefix(['v', 'V']).unwrap_or(text);
    let mut parts = text.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    Some((major, minor))
}

/// `data/keys.toml`: the keys the archive has been signed with.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Keys {
    /// The keys.
    pub keys: Vec<Key>,
}

/// One archive key.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Key {
    /// Version 4 fingerprint, upper-case hexadecimal.
    pub fingerprint: String,
    /// What the key is.
    pub name: String,
    /// When it expires, for people; the doctor reads expiry from the key.
    pub expires: String,
}

const ARCHIVE_TOML: &str = include_str!("../../../data/archive.toml");
const KEYS_TOML: &str = include_str!("../../../data/keys.toml");

/// The parsed archive table.
pub fn archive() -> &'static Archive {
    static TABLE: LazyLock<Archive> = LazyLock::new(|| {
        toml::from_str(ARCHIVE_TOML).expect("data/archive.toml is valid (checked by tests)")
    });
    &TABLE
}

/// The parsed keys table.
pub fn keys() -> &'static Keys {
    static TABLE: LazyLock<Keys> = LazyLock::new(|| {
        toml::from_str(KEYS_TOML).expect("data/keys.toml is valid (checked by tests)")
    });
    &TABLE
}

/// `data/packages.toml`: package versions with known bugs and obsolete
/// packages.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Packages {
    /// Versions with a bug a later version fixed.
    pub known_bugs: Vec<KnownBugEntry>,
    /// Packages from old releases and what replaces them.
    pub obsolete: Vec<ObsoleteEntry>,
}

/// One known-bug entry.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KnownBugEntry {
    /// Package name.
    pub package: String,
    /// Relations such as `>= 1.2.0`; a version has the bug when it fulfils
    /// all of them.
    #[serde(deserialize_with = "relations")]
    pub affected: Vec<Relation>,
    /// The first version without the bug.
    pub fixed: String,
    /// What the user sees.
    pub symptom: String,
    /// Where the bug and its fix are documented.
    pub sources: Vec<String>,
}

impl KnownBugEntry {
    /// Whether an installed version has the bug.
    pub fn affects(&self, version: &Version) -> bool {
        self.affected.iter().all(|r| r.fulfilled_by(version))
    }
}

/// One obsolete package.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ObsoleteEntry {
    /// Package name.
    pub package: String,
    /// The package that replaces it.
    pub replaced_by: String,
}

fn relations<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Vec<Relation>, D::Error> {
    Vec::<String>::deserialize(deserializer)?
        .iter()
        .map(|text| text.parse().map_err(serde::de::Error::custom))
        .collect()
}

const PACKAGES_TOML: &str = include_str!("../../../data/packages.toml");

/// The parsed packages table.
pub fn packages() -> &'static Packages {
    static TABLE: LazyLock<Packages> = LazyLock::new(|| {
        toml::from_str(PACKAGES_TOML).expect("data/packages.toml is valid (checked by tests)")
    });
    &TABLE
}

/// `data/xresources.toml`: keys programs read and renamed keys.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Xresources {
    /// Keys read by programs rather than by the window manager
    /// configuration.
    pub program_keys: Vec<String>,
    /// Renamed keys.
    pub renames: Vec<Rename>,
}

/// One rename.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rename {
    /// The old key, or, ending in `.`, the start of every old key.
    pub old: String,
    /// The new key or keys (the start of the new key for a prefix).
    pub new: Vec<String>,
    /// When it changed.
    pub release: String,
    /// The change that made it.
    pub source: String,
}

impl Rename {
    /// The new keys for `key`, when this rename covers it.
    pub fn new_keys(&self, key: &str) -> Option<Vec<String>> {
        if self.old.ends_with('.') {
            let rest = key.strip_prefix(&self.old).filter(|r| !r.is_empty())?;
            Some(self.new.iter().map(|n| format!("{n}{rest}")).collect())
        } else {
            (key == self.old).then(|| self.new.clone())
        }
    }
}

const XRESOURCES_TOML: &str = include_str!("../../../data/xresources.toml");

/// The parsed resources table.
pub fn xresources() -> &'static Xresources {
    static TABLE: LazyLock<Xresources> = LazyLock::new(|| {
        toml::from_str(XRESOURCES_TOML).expect("data/xresources.toml is valid (checked by tests)")
    });
    &TABLE
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xresources_table_parses() {
        let x = xresources();
        assert_eq!(x.program_keys.len(), 35);
        let mut sorted = x.program_keys.clone();
        sorted.sort();
        assert_eq!(sorted, x.program_keys);
        assert_eq!(x.renames.len(), 5);
        assert_eq!(
            x.renames[0].new_keys("i3-wm.gaps.inner.size"),
            Some(vec!["wm.gaps.inner.size".to_owned()])
        );
        assert_eq!(x.renames[0].new_keys("i3-wm."), None);
        assert_eq!(x.renames[4].new_keys("wm.program.lock").unwrap().len(), 2);
        assert_eq!(x.renames[4].new_keys("wm.program.lock_i3"), None);
    }

    #[test]
    fn packages_table_parses_and_fixed_versions_are_outside_the_ranges() {
        let p = packages();
        assert_eq!(p.known_bugs.len(), 9);
        for bug in &p.known_bugs {
            assert!(!bug.affected.is_empty(), "{}", bug.package);
            assert!(!bug.sources.is_empty(), "{}", bug.package);
            let fixed = Version::parse(&bug.fixed).unwrap();
            assert!(!bug.affects(&fixed), "{}", bug.package);
        }
        let flashback = &p.known_bugs[0];
        assert!(flashback.affects(&Version::parse("1.2.0-1ubuntu1-1regolith-noble").unwrap()));
        assert!(!flashback.affects(&Version::parse("1.3.1-1-1regolith-resolute").unwrap()));
        let obsolete: Vec<(&str, &str)> = p
            .obsolete
            .iter()
            .map(|o| (o.package.as_str(), o.replaced_by.as_str()))
            .collect();
        assert_eq!(
            obsolete,
            [
                ("i3-gaps-wm", "i3-wm"),
                ("regolith-i3-gaps-config", "regolith-wm-config"),
                ("regolith-styles", "regolith-look-default"),
            ]
        );
    }

    #[test]
    fn platforms_table_parses() {
        let p = platforms();
        assert_eq!(p.distributions, ["ubuntu", "debian"]);
        let debian: Vec<&str> = p.architectures.iter().map(|a| a.debian.as_str()).collect();
        assert_eq!(debian, ["amd64", "arm64"]);
    }

    #[test]
    fn archive_table_parses_and_answers_lookups() {
        let a = archive();
        assert_eq!(a.current_host, "archive.regolith-desktop.com");
        assert_eq!(a.architectures, ["amd64", "arm64", "all"]);
        assert!(a.has_component("ubuntu", "stable", "resolute", "v3.5"));
        assert!(a.has_component("ubuntu", "stable", "resolute", "main"));
        assert!(!a.has_component("ubuntu", "stable", "resolute", "v3.4"));
        assert!(!a.has_component("ubuntu", "testing", "noble", "v3.5"));
        assert!(a.has_component("ubuntu", "testing", "stonking", "main"));
        assert!(a.has_component("debian", "unstable", "testing", "main"));
        assert!(!a.has_component("debian", "stable", "testing", "main"));
        assert_eq!(a.newest_series("ubuntu", "stable", "plucky"), Some("v3.4"));
        assert_eq!(
            a.newest_series("debian", "stable", "bookworm"),
            Some("v3.5")
        );
        assert_eq!(a.newest_series("ubuntu", "testing", "noble"), None);
        let codenames: usize = a
            .suites
            .values()
            .flat_map(|c| c.values())
            .map(|m| m.len())
            .sum();
        assert_eq!(codenames, 10 + 3 + 10 + 10 + 4 + 4);
    }

    #[test]
    fn series_numbers_compare_numerically() {
        assert_eq!(series_number("v3.10"), Some((3, 10)));
        assert!(series_number("v3.10") > series_number("v3.9"));
        assert_eq!(series_number("3.5"), Some((3, 5)));
        assert_eq!(series_number("main"), None);
    }

    #[test]
    fn keys_table_parses() {
        let k = keys();
        let fingerprints: Vec<&str> = k.keys.iter().map(|k| k.fingerprint.as_str()).collect();
        assert_eq!(
            fingerprints,
            [
                "C91ECAB862037F9474087DBC7107DED133505B88",
                "FB9CEE656F304FFCC7A719F9BFE717649A5C3D08"
            ]
        );
    }
}
