//! Matching apt pin selectors against archives and package versions.

use crate::apt_preferences::{Kind, Record};
use crate::apt_regex::Regex;
use crate::apt_release::Release;
use crate::dpkg::filter::fnmatch;

fn is_pattern(text: &str) -> bool {
    text.contains(['*', '?', '['])
}

#[derive(Debug)]
enum Pattern {
    Glob(String),
    Regex(Option<Regex>),
}

impl Pattern {
    fn new(text: &str) -> Self {
        if let Some(regex) = regex_part(text) {
            Self::Regex(Regex::parse(regex))
        } else {
            Self::Glob(text.to_lowercase())
        }
    }

    fn matches(&self, text: &str) -> bool {
        match self {
            Self::Glob(pattern) => fnmatch(pattern, &text.to_lowercase()),
            Self::Regex(regex) => regex.as_ref().is_some_and(|regex| regex.matches(text)),
        }
    }
}

fn regex_part(text: &str) -> Option<&str> {
    text.strip_prefix('/')?.strip_suffix('/')
}

/// The archive attributes apt can compare for a particular package index.
#[derive(Clone, Copy)]
pub struct Archive<'a> {
    /// Downloaded header, when present.
    pub release: Option<&'a Release>,
    /// Source hostname.
    pub host: &'a str,
    /// Index component.
    pub component: &'a str,
    /// Index architecture.
    pub architecture: &'a str,
}

#[derive(Debug)]
struct ReleaseField {
    name: String,
    value: String,
    pattern: Pattern,
}

impl ReleaseField {
    fn new(fragment: &str) -> Self {
        let trimmed = fragment.trim();
        let (name, value) = trimmed
            .split_once('=')
            .filter(|(key, _)| key.trim().len() == 1)
            .unwrap_or(("", trimmed));
        let value = value.trim();
        Self {
            name: name.trim().to_ascii_lowercase(),
            value: value.to_owned(),
            pattern: Pattern::new(value),
        }
    }

    fn matches(&self, archive: Archive<'_>) -> bool {
        let Some(release) = archive.release else {
            return false;
        };
        let field = match self.name.as_str() {
            "a" => release.suite.as_deref(),
            "n" => release.codename.as_deref(),
            "v" => release.version.as_deref(),
            "l" => release.label.as_deref(),
            "o" => release.origin.as_deref(),
            "c" => Some(archive.component),
            "b" => Some(archive.architecture),
            "" if self
                .value
                .as_bytes()
                .first()
                .is_some_and(u8::is_ascii_digit) =>
            {
                release.version.as_deref()
            }
            "" => {
                return [release.suite.as_deref(), release.codename.as_deref()]
                    .into_iter()
                    .flatten()
                    .any(|value| self.pattern.matches(value));
            }
            _ => return false,
        };
        field.is_some_and(|value| self.pattern.matches(value))
    }
}

fn release_fields(text: &str) -> Vec<ReleaseField> {
    let mut regex = false;
    let mut escaped = false;
    let mut start = 0;
    let mut fields = Vec::new();
    for (index, ch) in text.char_indices() {
        if regex && ch == '\\' && !escaped {
            escaped = true;
            continue;
        }
        if ch == '/'
            && !escaped
            && (regex
                || text[start..index].trim_end().ends_with('=')
                || text[start..index].trim().is_empty())
        {
            regex = !regex;
        }
        if ch == ',' && !regex {
            fields.push(ReleaseField::new(&text[start..index]));
            start = index + 1;
        }
        escaped = false;
    }
    fields.push(ReleaseField::new(&text[start..]));
    fields
}

#[derive(Debug)]
enum PackagePattern {
    Name(String),
    Binary(Pattern),
    Source(Pattern),
}

impl PackagePattern {
    fn new(text: &str) -> Self {
        if let Some(source) = text.strip_prefix("src:") {
            Self::Source(Pattern::new(source))
        } else if is_pattern(text) || regex_part(text).is_some() {
            Self::Binary(Pattern::new(text))
        } else {
            Self::Name(text.to_owned())
        }
    }

    fn matches(&self, name: &str, source: &str) -> bool {
        match self {
            Self::Name(text) => text == name,
            Self::Binary(pattern) => pattern.matches(name),
            Self::Source(pattern) => pattern.matches(source),
        }
    }
}

#[derive(Debug)]
enum Selector {
    Release(Vec<ReleaseField>),
    Origin { text: String, allowed: bool },
    Version(Pattern),
    Prefix(String),
}

/// A parsed pin. File priority and record order are evaluated separately.
#[derive(Debug)]
pub struct Pin {
    general: bool,
    packages: Vec<PackagePattern>,
    selector: Selector,
}

impl Pin {
    /// Compile the matchers in a preference record.
    pub fn new(record: &Record) -> Self {
        let text = &record.selector;
        let selector = match record.kind {
            Kind::Release => Selector::Release(release_fields(text)),
            Kind::Origin => {
                let text = text
                    .strip_prefix('"')
                    .and_then(|rest| rest.strip_suffix('"'))
                    .unwrap_or(text);
                Selector::Origin {
                    text: text.to_lowercase(),
                    allowed: !text.contains(['/', ':']),
                }
            }
            Kind::Version => {
                if let Some(prefix) = text.strip_suffix('*') {
                    Selector::Prefix(prefix.to_owned())
                } else {
                    Selector::Version(Pattern::new(text))
                }
            }
        };
        Self {
            general: record.packages == "*",
            packages: record
                .packages
                .split_whitespace()
                .map(PackagePattern::new)
                .collect(),
            selector,
        }
    }

    /// Whether this is an archive-wide default.
    pub fn is_general(&self) -> bool {
        self.general
    }

    /// Match a binary or source package name.
    pub fn matches_package(&self, name: &str, source: &str) -> bool {
        self.general
            || self
                .packages
                .iter()
                .any(|pattern| pattern.matches(name, source))
    }

    /// Match an archive independently of its offered versions.
    pub fn matches_archive(&self, archive: Archive<'_>) -> bool {
        match &self.selector {
            Selector::Release(fields) => fields.iter().all(|field| field.matches(archive)),
            Selector::Origin { text, allowed } => {
                *allowed && fnmatch(text, &archive.host.to_lowercase())
            }
            Selector::Version(_) | Selector::Prefix(_) => false,
        }
    }

    /// Match a version and the archive offering it, if any.
    pub fn matches_version(&self, text: &str, archive: Option<Archive<'_>>) -> bool {
        match &self.selector {
            Selector::Version(pattern) => pattern.matches(text),
            Selector::Prefix(prefix) => text
                .get(..prefix.len())
                .is_some_and(|leading| leading.eq_ignore_ascii_case(prefix)),
            _ => archive.is_some_and(|archive| self.matches_archive(archive)),
        }
    }

    /// Whether the pin names Regolith's host, label, origin or a series.
    pub fn aimed_at_regolith(&self, host: &str) -> bool {
        match &self.selector {
            Selector::Origin { text, .. } => text.contains(&host.to_lowercase()),
            Selector::Release(fields) => fields.iter().any(|field| match field.name.as_str() {
                "o" | "l" => field.pattern.matches("Regolith"),
                "a" | "n" | "c" => is_series(&field.value),
                _ => false,
            }),
            _ => false,
        }
    }
}

fn is_series(text: &str) -> bool {
    text.strip_prefix('v')
        .and_then(|text| text.split_once('.'))
        .is_some_and(|(major, minor)| {
            [major, minor]
                .iter()
                .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
        })
}

/// A target release, with one compiled expression for all archive fields.
pub struct DefaultRelease {
    expression: Pattern,
    special: bool,
}

impl DefaultRelease {
    /// Compile the configured target release.
    pub fn new(value: &str) -> Self {
        Self {
            expression: Pattern::new(value),
            special: value.eq_ignore_ascii_case("now")
                || value
                    .split_once('=')
                    .is_some_and(|(field, value)| field.len() == 1 && !value.is_empty()),
        }
    }

    /// Match the suite, codename or version of a release.
    pub fn matches(&self, release: &Release) -> bool {
        [
            release.suite.as_deref(),
            release.codename.as_deref(),
            release.version.as_deref(),
        ]
        .into_iter()
        .flatten()
        .any(|value| self.expression.matches(value))
    }

    /// Whether apt accepts this target given the available releases.
    pub fn valid<'a>(&self, releases: impl IntoIterator<Item = &'a Release>) -> bool {
        self.special || releases.into_iter().any(|release| self.matches(release))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apt_preferences::Priority;

    fn pin(packages: &str, kind: Kind, selector: &str) -> Pin {
        Pin::new(&Record {
            path: String::new(),
            line: 1,
            packages: packages.into(),
            kind,
            selector: selector.into(),
            priority: Priority::Number(500),
        })
    }

    #[test]
    fn release_fields_and_origin_host() {
        let release = Release {
            suite: Some("stable".into()),
            codename: Some("noble".into()),
            version: Some("24.04".into()),
            label: Some("Regolith".into()),
            origin: Some("Regolith".into()),
            ..Release::default()
        };
        let archive = Archive {
            release: Some(&release),
            host: "archive.example",
            component: "v3.5",
            architecture: "amd64",
        };
        assert!(
            pin(
                "*",
                Kind::Release,
                "a=ST*, n=noble, v=24.04, l=/goli/, o=Regolith, c=v3.5, b=amd64"
            )
            .matches_archive(archive)
        );
        assert!(!pin("*", Kind::Release, "a=stable, b=arm64").matches_archive(archive));
        for value in ["stable", "noble", "24.04"] {
            assert!(pin("*", Kind::Release, value).matches_archive(archive));
        }
        assert!(pin("*", Kind::Origin, "\"ARCHIVE.*\"").matches_archive(archive));
        for value in [
            "https://archive.example",
            "archive.example/archive",
            "archive.example:443",
        ] {
            let record = pin("*", Kind::Origin, value);
            assert!(!record.matches_archive(archive));
            assert!(record.aimed_at_regolith("archive.example"));
        }
        assert!(pin("*", Kind::Release, "o=/goli/, c=v3.5").aimed_at_regolith("archive.example"));
        assert!(!pin("*", Kind::Release, "o=Ubuntu").aimed_at_regolith("archive.example"));
    }

    #[test]
    fn package_and_version_forms() {
        assert!(!pin("UPPER", Kind::Version, "*").matches_package("upper", "other"));
        assert!(
            pin("UP* /midd/ src:build-*", Kind::Version, "*").matches_package("upper", "other")
        );
        assert!(
            pin("UP* /midd/ src:build-*", Kind::Version, "*").matches_package("in-middle", "other")
        );
        assert!(
            pin("UP* /midd/ src:build-*", Kind::Version, "*")
                .matches_package("binary", "build-source")
        );
        for expression in ["1.2*", "1.[12]-?", "/1[.]2-./"] {
            assert!(pin("p", Kind::Version, expression).matches_version("1.2-4", None));
        }
        assert!(pin("p", Kind::Version, "1.2~RC*").matches_version("1.2~rc1", None));
        assert!(!pin("p", Kind::Version, "1.[12]*").matches_version("1.2-4", None));
    }

    #[test]
    fn release_regexes_can_contain_commas_and_escaped_slashes() {
        let release = Release {
            origin: Some("Regolith/Testing, Signed".into()),
            suite: Some("Testing".into()),
            ..Release::default()
        };
        let archive = Archive {
            release: Some(&release),
            host: "example.org",
            component: "v3.5",
            architecture: "arm64",
        };
        let record = pin("*", Kind::Release, r"o=/golith\/testing, signed/, a=TEST*");
        assert!(record.matches_archive(archive));
        assert!(pin("*", Kind::Release, "/^test[[:alpha:]]+$/").matches_archive(archive));
        assert!(!record.matches_version("1", None));
        assert!(!record.matches_archive(Archive {
            release: None,
            ..archive
        }));
        assert!(!pin("*", Kind::Release, "x=Testing").matches_archive(archive));
        assert!(!pin("*", Kind::Release, "o=/[invalid/").matches_archive(archive));
        assert!(!pin("*", Kind::Version, "1*").matches_archive(archive));
    }

    #[test]
    fn default_release_matches_suite_codename_or_version() {
        let release = Release {
            suite: Some("stable".into()),
            codename: Some("trixie".into()),
            version: Some("13.2".into()),
            ..Release::default()
        };
        for target in ["STABLE", "trix*", "/^13[.]2$/"] {
            assert!(DefaultRelease::new(target).valid([&release]), "{target}");
        }
        for target in ["testing", "a=", "suite=stable"] {
            assert!(!DefaultRelease::new(target).valid([&release]), "{target}");
        }
        assert!(!DefaultRelease::new("stable").valid([&Release::default()]));
    }

    #[test]
    fn aims_at_regolith_by_series_or_label() {
        for selector in ["l=REGOLITH", "a=v3.5", "n=v3.4", "c=v10.20"] {
            assert!(
                pin("*", Kind::Release, selector).aimed_at_regolith("example.org"),
                "{selector}"
            );
        }
        for selector in ["a=v3", "a=v3.", "c=v3.5x", "n=stable", "v=3.5"] {
            assert!(
                !pin("*", Kind::Release, selector).aimed_at_regolith("example.org"),
                "{selector}"
            );
        }
        assert!(!pin("pkg", Kind::Version, "1*").aimed_at_regolith("example.org"));
        assert!(!pin("*", Kind::Origin, "other.example").aimed_at_regolith("example.org"));
    }
}
