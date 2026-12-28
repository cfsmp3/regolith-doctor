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
    /// Fedora releases Regolith builds COPR packages for.
    pub fedora_releases: Vec<String>,
    /// Fedora development releases.
    pub fedora_development: Vec<String>,
    /// `os-release` IDs of the RHEL family.
    pub rhel_family: Vec<String>,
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

/// `data/copr.toml`: Regolith's COPR repositories on Fedora.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Copr {
    /// The hosts and path prefixes the projects are served from.
    pub hosts: Vec<CoprHost>,
    /// The projects.
    pub projects: Vec<CoprProject>,
}

/// One host and path prefix a COPR project is served from.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CoprHost {
    /// The host, compared case-insensitively.
    pub host: String,
    /// The path prefix, ending in `/`; compared as written.
    pub prefix: String,
}

/// One COPR project of the `@regolith` group.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CoprProject {
    /// The project name.
    pub name: String,
    /// The channel it is: `unstable`, `testing` or `stable`.
    pub channel: String,
    /// The chroots the project builds, `fedora-<release>-<arch>`.
    pub chroots: Vec<String>,
}

impl Copr {
    /// The project with this name.
    pub fn project(&self, name: &str) -> Option<&CoprProject> {
        self.projects.iter().find(|p| p.name == name)
    }
}

const ARCHIVE_TOML: &str = include_str!("../../../data/archive.toml");
const KEYS_TOML: &str = include_str!("../../../data/keys.toml");

/// The Regolith archive keyring the APT repairs install: the current
/// archive key as binary OpenPGP packets, byte for byte the
/// `/usr/share/keyrings/regolith-archive-keyring.gpg` of the
/// `regolith-archive-keyring` package. Binary, since every apt version
/// reads binary packets under a `.gpg` name, while several do not read
/// armour there.
pub const ARCHIVE_KEYRING: &[u8] = include_bytes!("../../../data/regolith-archive-keyring.gpg");
const COPR_TOML: &str = include_str!("../../../data/copr.toml");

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

/// The parsed COPR table.
pub fn copr() -> &'static Copr {
    static TABLE: LazyLock<Copr> = LazyLock::new(|| {
        toml::from_str(COPR_TOML).expect("data/copr.toml is valid (checked by tests)")
    });
    &TABLE
}

/// `data/copr-packages.toml`: the packages Regolith builds for Fedora.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CoprPackages {
    /// Names Fedora's own repositories have too.
    pub fedora: Vec<String>,
    /// Regolith programs only other COPRs build for Fedora.
    pub elsewhere: Vec<String>,
    /// The binary packages of the unstable project, debug packages left
    /// out.
    pub packages: Vec<String>,
}

/// What a package name is to Regolith on Fedora.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegolithName {
    /// Regolith's COPR builds it; `fedora` when Fedora's repositories
    /// have it too.
    Built {
        /// Whether Fedora's repositories have it too.
        fedora: bool,
    },
    /// A Regolith program only other COPRs build.
    Elsewhere,
}

impl CoprPackages {
    /// What `name` is, a `-debuginfo` or `-debugsource` package counting
    /// as the package it belongs to; `None` for a name that is not
    /// Regolith's.
    pub fn lookup(&self, name: &str) -> Option<RegolithName> {
        let base = name
            .strip_suffix("-debuginfo")
            .or_else(|| name.strip_suffix("-debugsource"))
            .unwrap_or(name);
        let has = |list: &[String]| list.iter().any(|n| n == base);
        if has(&self.packages) {
            Some(RegolithName::Built {
                fedora: has(&self.fedora),
            })
        } else if has(&self.elsewhere) {
            Some(RegolithName::Elsewhere)
        } else {
            None
        }
    }
}

const COPR_PACKAGES_TOML: &str = include_str!("../../../data/copr-packages.toml");

/// The parsed table of the packages Regolith builds for Fedora.
pub fn copr_packages() -> &'static CoprPackages {
    static TABLE: LazyLock<CoprPackages> = LazyLock::new(|| {
        toml::from_str(COPR_PACKAGES_TOML)
            .expect("data/copr-packages.toml is valid (checked by tests)")
    });
    &TABLE
}

/// `data/packages.toml`: package versions with known bugs, obsolete
/// packages, the providers of Regolith's features and the packages from
/// outside Regolith known to break it.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Packages {
    /// Versions with a bug a later version fixed.
    pub known_bugs: Vec<KnownBugEntry>,
    /// Packages from old releases and what replaces them.
    pub obsolete: Vec<ObsoleteEntry>,
    /// The package that usually provides each feature (PKG-004).
    pub features: Features,
    /// Packages from outside Regolith known to break it (PKG-009).
    pub third_party: ThirdParty,
}

/// The features PKG-004 looks for.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Features {
    /// A bar.
    pub bar: Feature,
    /// A key that opens the application launcher.
    pub launcher: Feature,
    /// A key that opens a terminal.
    pub terminal: Feature,
    /// The keys that open the settings application.
    pub settings: Feature,
    /// A compositor (X11).
    pub compositor: Feature,
    /// The clock block of the X11 bar.
    pub clock: Feature,
}

/// The providers of one feature.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Feature {
    /// The provider in the i3 session; `None` when the feature is not the
    /// i3 session's.
    #[serde(default)]
    pub i3: Option<String>,
    /// The provider in the sway session; `None` when the feature is not
    /// the sway session's.
    #[serde(default)]
    pub sway: Option<String>,
    /// The i3 provider when GNOME's settings application is the one
    /// installed.
    #[serde(default)]
    pub gnome_i3: Option<String>,
    /// The sway provider when GNOME's settings application is the one
    /// installed.
    #[serde(default)]
    pub gnome_sway: Option<String>,
    /// The package shipping the start script the provider's partial runs.
    #[serde(default)]
    pub init: Option<String>,
    /// The names of the shipped partials through which it is provided.
    #[serde(default)]
    pub partials: Vec<String>,
}

/// The packages from outside Regolith known to break it.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ThirdParty {
    /// A source package whose binaries must share one version.
    pub mesa: SplitSource,
    /// A program path that must not lead to a package's file.
    pub netcat: OwnedPath,
}

/// The binaries of one source package, all installed at one version.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SplitSource {
    /// The source package.
    pub source: String,
}

/// A path that breaks a Regolith package when it leads to a file of
/// another package.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OwnedPath {
    /// The path, inside the root.
    pub path: String,
    /// The package whose file breaks it.
    pub package: String,
    /// The Regolith package that needs something else at the path.
    pub needed_by: String,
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

/// `data/releases.toml`: Ubuntu's upgrade indexes as the release upgrader
/// reads them.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Releases {
    /// Codenames of the releases with long-term support.
    pub lts: Vec<String>,
    /// The four indexes.
    pub lists: ReleaseLists,
}

/// The four upgrade indexes, each with its rows in file order.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseLists {
    /// `meta-release`.
    pub normal: Vec<ReleaseRow>,
    /// `meta-release-lts`.
    pub lts: Vec<ReleaseRow>,
    /// `meta-release-development`.
    pub development: Vec<ReleaseRow>,
    /// `meta-release-lts-development`.
    #[serde(rename = "lts-development")]
    pub lts_development: Vec<ReleaseRow>,
}

/// One row of an upgrade index.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseRow {
    /// `Dist`.
    pub codename: String,
    /// `Version`, such as `26.04.1 LTS`.
    pub version: String,
    /// `Supported`.
    pub supported: bool,
}

impl Releases {
    /// Every row of every index, in the order `normal`, `lts`,
    /// `development`, `lts-development`.
    pub fn rows(&self) -> impl Iterator<Item = &ReleaseRow> {
        let lists = &self.lists;
        lists
            .normal
            .iter()
            .chain(&lists.lts)
            .chain(&lists.development)
            .chain(&lists.lts_development)
    }

    /// The first row of a codename in any index.
    pub fn row(&self, codename: &str) -> Option<&ReleaseRow> {
        self.rows().find(|row| row.codename == codename)
    }

    /// Whether a codename is an LTS release.
    pub fn is_lts(&self, codename: &str) -> bool {
        self.lts.iter().any(|c| c == codename)
    }
}

impl ReleaseRow {
    /// The release number without the point release or `LTS`: `26.04`
    /// for `26.04.1 LTS`.
    pub fn release(&self) -> String {
        let number = self.version.split_whitespace().next().unwrap_or_default();
        number.split('.').take(2).collect::<Vec<_>>().join(".")
    }
}

const RELEASES_TOML: &str = include_str!("../../../data/releases.toml");

/// The parsed releases table.
pub fn releases() -> &'static Releases {
    static TABLE: LazyLock<Releases> = LazyLock::new(|| {
        toml::from_str(RELEASES_TOML).expect("data/releases.toml is valid (checked by tests)")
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
    /// Program keys whose value the program passes on as it stands, with
    /// the form it must have.
    pub program_types: BTreeMap<String, ProgramType>,
    /// Families of keys a program reads under one prefix, known only where
    /// the installed program holds its marker.
    pub program_families: Vec<ProgramFamily>,
}

/// Keys a program reads under one prefix.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProgramFamily {
    /// The start of every key of the family.
    pub prefix: String,
    /// The program file, as a path inside the root.
    pub program: String,
    /// The bytes the program holds when it reads the family.
    pub marker: String,
    /// What reads the keys.
    pub source: String,
}

impl ProgramFamily {
    /// Whether `key` belongs to the family: the prefix and something after
    /// it.
    pub fn covers(&self, key: &str) -> bool {
        key.strip_prefix(&self.prefix)
            .is_some_and(|rest| !rest.is_empty())
    }

    /// Whether the program installed under `fs` holds the marker; an
    /// absent or unreadable file does not.
    pub fn installed(&self, fs: &doctor_core::RootFs) -> bool {
        let marker = self.marker.as_bytes();
        fs.read(&self.program)
            .ok()
            .flatten()
            .is_some_and(|bytes| bytes.windows(marker.len()).any(|w| w == marker))
    }
}

/// The form a program key's value must have.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ProgramType {
    /// GVariant text of a boolean, as `dconf write` takes it: `true` or
    /// `false`, nothing else.
    DconfBoolean,
    /// Digits.
    Integer,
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

/// `data/fonts.toml`: the packages that install font families.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Fonts {
    /// One entry per Debian package (Regolith's COPR has the Nerd Font
    /// packages under the same names).
    pub fonts: Vec<FontPackage>,
    /// One entry per Fedora package.
    pub fedora: Vec<FontPackage>,
    /// Old names of families Fedora packages under a new name.
    pub fedora_renamed: Vec<RenamedFamilies>,
    /// Families no Fedora repository packages.
    pub not_in_fedora: Vec<AbsentFamilies>,
    /// What stands in for a Nerd Font on Fedora.
    pub nerd: NerdFonts,
}

/// A package and the families it installs.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FontPackage {
    /// Package name.
    pub package: String,
    /// The families, as fontconfig names them.
    pub families: Vec<String>,
}

/// Old family names, and the family and Fedora package they are now.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RenamedFamilies {
    /// The old names.
    pub families: Vec<String>,
    /// The family's name today.
    pub family: String,
    /// Its Fedora package.
    pub package: String,
}

/// Families Fedora does not package, and the nearest Fedora family.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AbsentFamilies {
    /// The families.
    pub families: Vec<String>,
    /// Where they come from, for people ("Ubuntu's own font").
    pub origin: String,
    /// The nearest family Fedora packages.
    pub nearest: String,
    /// Its Fedora package.
    pub package: String,
}

/// The Fedora stand-ins for Nerd Fonts.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NerdFonts {
    /// The package with the icons alone (Regolith's COPR).
    pub symbols: String,
    /// The family for a base Fedora does not package.
    pub fallback: String,
    /// The names Nerd Fonts gives some base families.
    pub aliases: BTreeMap<String, String>,
    /// Nerd Fonts 2's names of bases that Nerd Fonts 3 renamed.
    pub renamed: BTreeMap<String, String>,
}

/// What an rpm system can install for a family it lacks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FedoraFont<'a> {
    /// This package has the family.
    Install(&'a str),
    /// The family is an old name of `family`, which `package` has.
    Renamed {
        /// Who gave the old name, and so which repository has `package`.
        by: Renaming,
        /// The family's name today.
        family: String,
        /// The package.
        package: &'a str,
    },
    /// No repository has the family; `family` is the nearest one, and
    /// `packages` install it (with the icons, for a Nerd Font).
    Nearest {
        /// What the missing family is, for people.
        origin: &'a str,
        /// The family to name instead.
        family: String,
        /// The packages to install.
        packages: Vec<&'a str>,
    },
}

/// Where an old family name comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Renaming {
    /// Nerd Fonts 2 named the font so; Regolith's COPR has it under its
    /// Nerd Fonts 3 name.
    NerdFonts2,
    /// The font's makers renamed it; Fedora packages it under the new name.
    Upstream,
}

/// The family an Xft or fontconfig pattern names first
/// (`xft:Fira Code:pixelsize=12`, `Fira Code-12`): the name without a
/// leading `xft:`, what follows the first `:`, a trailing `-<size>` and a
/// trailing `;`, with `\` escapes undone. A plain family name comes back
/// as it is, trimmed. This reads only as much of a pattern as a lookup by
/// name needs; it is not a pattern parser.
pub fn pattern_family(name: &str) -> String {
    let name = name.trim();
    let name = match name.get(..4) {
        Some(prefix) if prefix.eq_ignore_ascii_case("xft:") => &name[4..],
        _ => name,
    };
    let mut out = String::with_capacity(name.len());
    let mut dash: Option<usize> = None;
    let mut chars = name.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => out.extend(chars.next()),
            ':' => break,
            '-' => {
                dash = Some(out.len());
                out.push(c);
            }
            c => out.push(c),
        }
    }
    if let Some(at) = dash {
        let size = out[at + 1..].trim();
        if size.bytes().any(|b| b.is_ascii_digit())
            && size.bytes().all(|b| b.is_ascii_digit() || b == b'.')
        {
            out.truncate(at);
        }
    }
    out.trim().trim_end_matches(';').trim_end().to_owned()
}

/// What a Nerd Font no repository has is, for people.
const NERD: &str = "a Nerd Font, which neither Fedora's nor Regolith's repositories have";

/// The same for a variant of one that Regolith's COPR has.
const NERD_VARIANT: &str =
    "a variant of a Nerd Font that neither Fedora's nor Regolith's repositories have";

/// Whether a family list names `folded` (see
/// [`doctor_core::fonts::fold_family`]).
fn names(families: &[String], folded: &str) -> bool {
    families
        .iter()
        .any(|f| doctor_core::fonts::fold_family(f) == folded)
}

/// A Nerd Font name split into its base family and the rest: what
/// precedes `Nerd Font` and the rest from there on, or a trailing ` NF`,
/// ` NFM` or ` NFP`.
fn nerd_split(family: &str) -> Option<(&str, &str)> {
    let lower = family.to_ascii_lowercase();
    let at = match lower.find("nerd font") {
        Some(at) => at,
        None => [" NF", " NFM", " NFP"]
            .iter()
            .find_map(|suffix| family.strip_suffix(suffix))?
            .len(),
    };
    let base = family[..at].trim();
    (!base.is_empty()).then(|| (base, family[at..].trim()))
}

impl Fonts {
    /// The package that installs `family`, compared fontconfig's way.
    pub fn package_for(&self, family: &str) -> Option<&str> {
        let family = doctor_core::fonts::fold_family(family);
        self.fonts
            .iter()
            .find(|p| names(&p.families, &family))
            .map(|p| p.package.as_str())
    }

    /// The Fedora package of a family Fedora packages.
    fn fedora_package(&self, folded: &str) -> Option<&str> {
        self.fedora
            .iter()
            .find(|p| names(&p.families, folded))
            .map(|p| p.package.as_str())
    }

    /// What an rpm system can install for `family`: Fedora's package of
    /// it, else the Regolith COPR package of the table of Debian names,
    /// else, for an Ubuntu font or a Nerd Font no repository has, the
    /// nearest family a repository has: for a Nerd Font, the same font in
    /// Regolith's COPR under its Nerd Fonts 3 name or as its plain variant,
    /// else the base family's Fedora package with the icons. An old name
    /// of a family Fedora packages under a new one gives that one. A name
    /// written as an Xft pattern is looked up by its family
    /// ([`pattern_family`]).
    pub fn on_fedora<'a>(&'a self, family: &str) -> Option<FedoraFont<'a>> {
        let family = pattern_family(family);
        let family = family.as_str();
        let folded = doctor_core::fonts::fold_family(family);
        if let Some(package) = self.fedora_package(&folded) {
            return Some(FedoraFont::Install(package));
        }
        if let Some(r) = self
            .fedora_renamed
            .iter()
            .find(|r| names(&r.families, &folded))
        {
            return Some(FedoraFont::Renamed {
                by: Renaming::Upstream,
                family: r.family.clone(),
                package: &r.package,
            });
        }
        if let Some(package) = self.package_for(family) {
            return Some(FedoraFont::Install(package));
        }
        let absent = |folded: &str| {
            self.not_in_fedora
                .iter()
                .find(|a| names(&a.families, folded))
        };
        if let Some(a) = absent(&folded) {
            return Some(FedoraFont::Nearest {
                origin: &a.origin,
                family: a.nearest.clone(),
                packages: vec![&a.package],
            });
        }
        let (base, rest) = nerd_split(family)?;
        let lookup = |table: &'a BTreeMap<String, String>, name: &str| {
            let folded = doctor_core::fonts::fold_family(name);
            table
                .iter()
                .find(|(key, _)| doctor_core::fonts::fold_family(key) == folded)
                .map(|(_, value)| value.as_str())
        };
        // A Nerd Fonts 2 name, or a variant, of a family Regolith's COPR has.
        let renamed = lookup(&self.nerd.renamed, base);
        let today = renamed.unwrap_or(base);
        if let Some(package) = self.package_for(&format!("{today} {rest}")) {
            if renamed.is_some() {
                return Some(FedoraFont::Renamed {
                    by: Renaming::NerdFonts2,
                    family: format!("{today} {rest}"),
                    package,
                });
            }
        }
        let plain = format!("{today} Nerd Font");
        if let Some(package) = self.package_for(&plain) {
            return Some(FedoraFont::Nearest {
                origin: NERD_VARIANT,
                family: plain,
                packages: vec![package],
            });
        }
        // Else the base family as Fedora packages it, with the icons.
        let base = lookup(&self.nerd.aliases, today).unwrap_or(today);
        let base = doctor_core::fonts::fold_family(base);
        let (nearest, package) = match (self.fedora_package(&base), absent(&base)) {
            (Some(package), _) => {
                let family = self
                    .fedora
                    .iter()
                    .flat_map(|p| &p.families)
                    .find(|f| doctor_core::fonts::fold_family(f) == base)?;
                (family.as_str(), package)
            }
            (None, Some(a)) => (a.nearest.as_str(), a.package.as_str()),
            (None, None) => {
                let fallback = doctor_core::fonts::fold_family(&self.nerd.fallback);
                (self.nerd.fallback.as_str(), self.fedora_package(&fallback)?)
            }
        };
        Some(FedoraFont::Nearest {
            origin: NERD,
            family: nearest.to_owned(),
            packages: vec![package, &self.nerd.symbols],
        })
    }
}

const FONTS_TOML: &str = include_str!("../../../data/fonts.toml");

/// The parsed fonts table.
pub fn fonts() -> &'static Fonts {
    static TABLE: LazyLock<Fonts> = LazyLock::new(|| {
        toml::from_str(FONTS_TOML).expect("data/fonts.toml is valid (checked by tests)")
    });
    &TABLE
}

/// `data/fedora.toml`: what Fedora has in place of Debian-only commands,
/// helper paths and Snap applications.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Fedora {
    /// Debian-only commands.
    pub commands: Vec<DebianCommand>,
    /// Helpers by file name.
    pub helpers: Vec<Helper>,
    /// Snap applications by name.
    pub snaps: Vec<Snap>,
}

/// Where a Debian-only command is recognised.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Position {
    /// Anywhere on a line.
    #[default]
    Any,
    /// Only where a command starts.
    Command,
}

/// A command Debian has and Fedora does not.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DebianCommand {
    /// The Debian command.
    pub debian: String,
    /// The Fedora command to use instead.
    pub fedora: String,
    /// The Fedora package with that command; empty when every system has
    /// it.
    pub package: String,
    /// What the Debian command is, for people.
    pub what: String,
    /// Where the word counts.
    #[serde(default)]
    pub position: Position,
}

/// A helper program Debian keeps outside the PATH.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Helper {
    /// Its file name.
    pub name: String,
    /// Where Fedora has it, or the program that stands in for it.
    pub path: String,
    /// The Fedora package with that file.
    pub package: String,
    /// Why another program stands in, when Fedora lacks this one.
    pub instead: Option<String>,
}

/// A Snap application and what Fedora offers instead.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Snap {
    /// The name under `/snap/bin`.
    pub name: String,
    /// The Fedora package, when Fedora packages it.
    pub package: Option<String>,
    /// The package's command, when it is not `/usr/bin/<name>`.
    pub command: Option<String>,
    /// The Flathub application id, when Fedora does not package it.
    pub flatpak: Option<String>,
}

impl Fedora {
    /// The Debian-only command named `word`.
    pub fn command(&self, word: &str) -> Option<&DebianCommand> {
        self.commands.iter().find(|c| c.debian == word)
    }

    /// The helper whose file name is `name`.
    pub fn helper(&self, name: &str) -> Option<&Helper> {
        self.helpers.iter().find(|h| h.name == name)
    }

    /// The Snap application named `name`.
    pub fn snap(&self, name: &str) -> Option<&Snap> {
        self.snaps.iter().find(|s| s.name == name)
    }
}

const FEDORA_TOML: &str = include_str!("../../../data/fedora.toml");

/// The parsed Fedora table.
pub fn fedora() -> &'static Fedora {
    static TABLE: LazyLock<Fedora> = LazyLock::new(|| {
        toml::from_str(FEDORA_TOML).expect("data/fedora.toml is valid (checked by tests)")
    });
    &TABLE
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fedora_table_parses_and_answers_lookups() {
        let f = fedora();
        assert_eq!(f.commands.len(), 9);
        let apt = f.command("apt").unwrap();
        assert_eq!(
            (apt.fedora.as_str(), apt.position),
            ("dnf", Position::Command)
        );
        let query = f.command("dpkg-query").unwrap();
        assert_eq!(
            (query.fedora.as_str(), query.position),
            ("rpm", Position::Any)
        );
        assert_eq!(
            f.command("x-terminal-emulator").unwrap().position,
            Position::Any
        );
        assert!(f.command("gnome-terminal").is_none());
        assert_eq!(
            f.helper("polkit-mate-authentication-agent-1").unwrap().path,
            "/usr/libexec/polkit-mate-authentication-agent-1"
        );
        assert!(
            f.helper("polkit-gnome-authentication-agent-1")
                .unwrap()
                .instead
                .is_some()
        );
        // Every Snap entry names exactly one way to get the program.
        for snap in &f.snaps {
            assert!(
                snap.package.is_some() != snap.flatpak.is_some(),
                "{}",
                snap.name
            );
            assert!(
                snap.command.is_none() || snap.package.is_some(),
                "{}",
                snap.name
            );
        }
        assert_eq!(
            f.snap("slack").unwrap().flatpak.as_deref(),
            Some("com.slack.Slack")
        );
    }

    #[test]
    fn fedora_font_advice() {
        let f = fonts();
        let on = |family: &str| f.on_fedora(family);
        assert_eq!(
            on("JetBrains Mono"),
            Some(FedoraFont::Install("jetbrains-mono-fonts"))
        );
        assert_eq!(
            on("Hack"),
            Some(FedoraFont::Install("source-foundry-hack-fonts"))
        );
        assert_eq!(
            on("Hack Nerd Font Mono"),
            Some(FedoraFont::Install("fonts-nerd-font-hack"))
        );
        assert_eq!(
            on("Ubuntu Mono"),
            Some(FedoraFont::Nearest {
                origin: "Ubuntu's own font, which no Fedora repository has",
                family: "Noto Sans Mono".into(),
                packages: vec!["google-noto-sans-mono-fonts"],
            })
        );
        assert_eq!(
            on("JetBrainsMono Nerd Font Mono"),
            Some(FedoraFont::Nearest {
                origin: NERD,
                family: "JetBrains Mono".into(),
                packages: vec!["jetbrains-mono-fonts", "fonts-nerd-font-symbols"],
            })
        );
        assert_eq!(
            on("BitstreamVeraSansMono Nerd Font Mono"),
            Some(FedoraFont::Renamed {
                by: Renaming::NerdFonts2,
                family: "BitstromWera Nerd Font Mono".into(),
                package: "fonts-nerd-font-bitstreamverasansmono",
            })
        );
        assert_eq!(
            on("Hack Nerd Font Propo"),
            Some(FedoraFont::Nearest {
                origin: NERD_VARIANT,
                family: "Hack Nerd Font".into(),
                packages: vec!["fonts-nerd-font-hack"],
            })
        );
        let nearest = |family: &str| match on(family) {
            Some(FedoraFont::Nearest { family, .. }) => Some(family),
            _ => None,
        };
        assert_eq!(
            nearest("BlexMono Nerd Font Text").as_deref(),
            Some("IBM Plex Mono")
        );
        assert_eq!(
            nearest("TerminusTTF Nerd Font Mono").as_deref(),
            Some("Terminus (TTF)")
        );
        assert_eq!(nearest("Ubuntu Nerd Font").as_deref(), Some("Noto Sans"));
        assert_eq!(
            nearest("Maple Mono NF").as_deref(),
            Some("DejaVu Sans Mono")
        );
        assert_eq!(
            nearest("CommitMono Nerd Font").as_deref(),
            Some("DejaVu Sans Mono")
        );
        assert_eq!(on("Berkeley Mono"), None);
        assert_eq!(on("Nerd Font"), None);
        // Every family the Nerd Font tables lead to has a package.
        let fold = doctor_core::fonts::fold_family;
        assert!(f.fedora_package(&fold(&f.nerd.fallback)).is_some());
        for real in f.nerd.aliases.values() {
            assert!(f.fedora_package(&fold(real)).is_some(), "{real}");
        }
        for today in f.nerd.renamed.values() {
            assert!(
                f.package_for(&format!("{today} Nerd Font")).is_some(),
                "{today}"
            );
        }
        // Every renamed family's new name is a family its package has.
        for r in &f.fedora_renamed {
            assert_eq!(
                f.fedora_package(&fold(&r.family)),
                Some(r.package.as_str()),
                "{}",
                r.family
            );
        }
    }

    #[test]
    fn fedora_font_advice_for_the_families_fedora_has() {
        let f = fonts();
        let on = |family: &str| f.on_fedora(family);
        assert_eq!(
            on("Source Code Pro"),
            Some(FedoraFont::Install("adobe-source-code-pro-fonts"))
        );
        assert_eq!(
            on("Fira Code"),
            Some(FedoraFont::Install("fira-code-fonts"))
        );
        assert_eq!(on("FiraCode"), Some(FedoraFont::Install("fira-code-fonts")));
        // Fedora has Source Sans Pro under its new name.
        let source_sans = Some(FedoraFont::Renamed {
            by: Renaming::Upstream,
            family: "Source Sans 3".into(),
            package: "adobe-source-sans-pro-fonts",
        });
        assert_eq!(on("Source Sans Pro"), source_sans);
        assert_eq!(on("sourcesanspro"), source_sans);
        assert_eq!(
            on("Source Sans 3"),
            Some(FedoraFont::Install("adobe-source-sans-pro-fonts"))
        );
    }

    #[test]
    fn xft_patterns_are_looked_up_by_their_family() {
        let f = fonts();
        let on = |family: &str| f.on_fedora(family);
        assert_eq!(
            on("Source Code Pro:pixelsize=16:antialias=true:autohint=true"),
            Some(FedoraFont::Install("adobe-source-code-pro-fonts"))
        );
        assert_eq!(
            on("Fira Code:pixelsize=12:style=Light:antialias=true:autohint=true;"),
            Some(FedoraFont::Install("fira-code-fonts"))
        );
        assert_eq!(
            on("xft:FiraCode:pixelsize=13:antialias=true:hinting=true"),
            Some(FedoraFont::Install("fira-code-fonts"))
        );
        assert_eq!(on("XFT:Source Sans Pro-11"), on("Source Sans Pro"),);
        // The Nerd Font tables see the family, not the decorations.
        assert_eq!(
            on("xft:BitstreamVeraSansMono Nerd Font:size=12"),
            Some(FedoraFont::Renamed {
                by: Renaming::NerdFonts2,
                family: "BitstromWera Nerd Font".into(),
                package: "fonts-nerd-font-bitstreamverasansmono",
            })
        );
        assert_eq!(
            on("xft:Hack Nerd Font Mono:size=10"),
            Some(FedoraFont::Install("fonts-nerd-font-hack"))
        );
        assert_eq!(on("xft:Berkeley Mono:size=12"), None);
        // dpkg's table is not read leniently.
        assert_eq!(f.package_for("xft:Hack:size=10"), None);
    }

    #[test]
    fn pattern_families() {
        for (name, family) in [
            ("Fira Code", "Fira Code"),
            ("  Fira Code  ", "Fira Code"),
            ("xft:Fira Code", "Fira Code"),
            ("Xft:Fira Code:size=12", "Fira Code"),
            ("Fira Code-12", "Fira Code"),
            ("Fira Code-10.5:antialias=true", "Fira Code"),
            ("Fira Code:pixelsize=12;", "Fira Code"),
            ("Fira Code;", "Fira Code"),
            ("Iosevka-Term", "Iosevka-Term"),
            ("Iosevka\\-12", "Iosevka-12"),
            ("Foo\\:Bar:size=1", "Foo:Bar"),
            ("xft:", ""),
            (":size=12", ""),
            ("Font-", "Font-"),
            ("Ünïcode Sans", "Ünïcode Sans"),
        ] {
            assert_eq!(pattern_family(name), family, "{name}");
        }
    }

    #[test]
    fn fonts_table_parses_and_answers_lookups() {
        let f = fonts();
        assert_eq!(f.fonts.len(), 12);
        let families: usize = f.fonts.iter().map(|p| p.families.len()).sum();
        assert_eq!(families, 33);
        assert_eq!(f.package_for("Hack"), Some("fonts-hack"));
        assert_eq!(
            f.package_for("hacknerdfontmono"),
            Some("fonts-nerd-font-hack")
        );
        assert_eq!(
            f.package_for("MesloLGSDZ Nerd Font"),
            Some("fonts-nerd-font-meslo")
        );
        assert_eq!(
            f.package_for("BitstromWera Nerd Font"),
            Some("fonts-nerd-font-bitstreamverasansmono")
        );
        assert_eq!(f.package_for("Source Code Pro"), None);
    }

    #[test]
    fn program_families_need_their_marker() {
        let families = &xresources().program_families;
        assert_eq!(families.len(), 1);
        let icons = &families[0];
        assert_eq!(icons.prefix, "wm.workspace.icon.");
        assert!(icons.covers("wm.workspace.icon.foot"));
        assert!(!icons.covers("wm.workspace.icon."));
        assert!(!icons.covers("wm.workspace.icons.foot"));
        let tree = doctor_core::testutil::TempTree::new();
        let fs = doctor_core::RootFs::new(tree.root()).unwrap();
        assert!(!icons.installed(&fs));
        tree.file(&icons.program, "#!/bin/sh\n# legacy\n");
        assert!(!icons.installed(&fs));
        tree.file(&icons.program, "#!/bin/sh\n# workspace-names\n");
        assert!(icons.installed(&fs));
    }

    #[test]
    fn xresources_table_parses() {
        let x = xresources();
        assert_eq!(x.program_keys.len(), 59);
        let mut sorted = x.program_keys.clone();
        sorted.sort();
        assert_eq!(sorted, x.program_keys);
        assert_eq!(x.renames.len(), 5);
        assert_eq!(x.program_types.len(), 3);
        assert!(
            x.program_types.keys().all(|k| x.program_keys.contains(k)),
            "every typed key is a program key"
        );
        assert_eq!(
            x.program_types["gnome.terminal.audible-bell"],
            ProgramType::DconfBoolean
        );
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
        assert_eq!(p.known_bugs.len(), 10);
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
    fn feature_providers_and_third_party_rows_parse() {
        let f = &packages().features;
        let per_wm = |feature: &Feature| (feature.i3.clone(), feature.sway.clone());
        let both = |i3: &str, sway: &str| (Some(i3.to_owned()), Some(sway.to_owned()));
        assert_eq!(
            per_wm(&f.bar),
            both("regolith-i3-i3xrocks", "regolith-sway-i3status-rs")
        );
        assert_eq!(
            per_wm(&f.launcher),
            both("regolith-i3-ilia", "regolith-sway-ilia")
        );
        assert_eq!(
            per_wm(&f.terminal),
            both("regolith-wm-base-launchers", "regolith-wm-base-launchers")
        );
        assert_eq!(
            per_wm(&f.settings),
            both(
                "regolith-i3-control-center-regolith",
                "regolith-sway-control-center-regolith"
            )
        );
        assert_eq!(
            (
                f.settings.gnome_i3.as_deref(),
                f.settings.gnome_sway.as_deref()
            ),
            (
                Some("regolith-i3-control-center-gnome"),
                Some("regolith-sway-control-center-gnome")
            )
        );
        assert_eq!(
            (f.compositor.i3.as_deref(), f.compositor.sway.as_deref()),
            (Some("regolith-i3-compositor"), None)
        );
        assert_eq!(
            f.compositor.init.as_deref(),
            Some("regolith-compositor-picom-glx")
        );
        assert_eq!(
            (f.clock.i3.as_deref(), f.clock.sway.as_deref()),
            (Some("i3xrocks-time"), None)
        );
        let t = &packages().third_party;
        assert_eq!(t.mesa.source, "mesa");
        assert_eq!(
            (
                t.netcat.path.as_str(),
                t.netcat.package.as_str(),
                t.netcat.needed_by.as_str()
            ),
            ("/usr/bin/nc", "netcat-traditional", "i3xrocks-rofication")
        );
    }

    #[test]
    fn platforms_table_parses() {
        let p = platforms();
        assert_eq!(p.distributions, ["ubuntu", "debian"]);
        let debian: Vec<&str> = p.architectures.iter().map(|a| a.debian.as_str()).collect();
        assert_eq!(debian, ["amd64", "arm64"]);
        assert_eq!(p.fedora_releases, ["44", "45"]);
        assert_eq!(p.fedora_development, ["rawhide"]);
        assert_eq!(p.rhel_family, ["rhel", "centos", "almalinux", "rocky"]);
    }

    #[test]
    fn copr_table_parses_and_covers_the_channels() {
        let c = copr();
        assert_eq!(c.hosts.len(), 2);
        let channels: Vec<(&str, &str)> = c
            .projects
            .iter()
            .map(|p| (p.name.as_str(), p.channel.as_str()))
            .collect();
        assert_eq!(
            channels,
            [
                ("regolith-unstable", "unstable"),
                ("regolith-testing", "testing"),
                ("regolith", "stable"),
            ]
        );
        for project in &c.projects {
            assert_eq!(project.chroots.len(), 6, "{}", project.name);
            assert!(project.chroots.contains(&"fedora-45-x86_64".to_owned()));
            assert!(!project.chroots.iter().any(|c| c.starts_with("fedora-43-")));
        }
    }

    #[test]
    fn copr_packages_table_parses_and_answers_lookups() {
        let t = copr_packages();
        assert_eq!(t.packages.len(), 161);
        let mut sorted = t.packages.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(sorted, t.packages);
        assert!(t.packages.iter().all(|n| !n.ends_with("-debuginfo")));
        assert!(t.fedora.iter().all(|n| t.packages.contains(n)));
        assert!(t.elsewhere.iter().all(|n| !t.packages.contains(n)));
        let built = Some(RegolithName::Built { fedora: false });
        assert_eq!(t.lookup("regolith-desktop"), built);
        assert_eq!(t.lookup("ilia-debuginfo"), built);
        assert_eq!(t.lookup("i3xrocks-debugsource"), built);
        assert_eq!(
            t.lookup("gnome-flashback"),
            Some(RegolithName::Built { fedora: true })
        );
        assert_eq!(t.lookup("remontoire"), Some(RegolithName::Elsewhere));
        assert_eq!(t.lookup("bash"), None);
        assert_eq!(t.lookup("-debuginfo"), None);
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
    fn releases_table_parses() {
        let r = releases();
        assert_eq!(r.lts, ["focal", "jammy", "noble", "resolute"]);
        let lists = &r.lists;
        let sizes = [
            lists.normal.len(),
            lists.lts.len(),
            lists.development.len(),
            lists.lts_development.len(),
        ];
        assert_eq!(sizes, [13, 4, 3, 2]);
        assert_eq!(r.row("focal").unwrap().version, "20.04.5 LTS");
        assert_eq!(r.row("resolute").unwrap().release(), "26.04");
        assert_eq!(r.row("stonking").unwrap().release(), "26.10");
        assert!(r.row("tenacious").is_some_and(|row| !row.supported));
        assert!(r.row("bionic").is_none());
        assert!(r.is_lts("noble") && !r.is_lts("stonking"));
        // Every LTS codename has a row.
        assert!(r.lts.iter().all(|c| r.row(c).is_some()));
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

    #[test]
    fn the_bundled_keyring_holds_the_current_key_in_binary() {
        // Binary packets, not armour.
        assert!(!ARCHIVE_KEYRING.starts_with(b"-----BEGIN"));
        let found = doctor_core::openpgp::read_keyring(ARCHIVE_KEYRING);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].fingerprint, keys().keys[0].fingerprint);
        assert_eq!(found[0].expires, None);
        // The checksum the package's md5sums record for the file.
        let mut md5 = doctor_core::md5::Md5::new();
        md5.update(ARCHIVE_KEYRING);
        assert_eq!(md5.finish_hex(), "a62d48633f6bd0df63df703819ae18e2");
    }
}
