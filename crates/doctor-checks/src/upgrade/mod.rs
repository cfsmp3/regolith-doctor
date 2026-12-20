//! `upgrade-check`: what an Ubuntu release upgrade to another codename
//! would do to Regolith on the inspected system, worked out from files
//! only.
//!
//! - [`route`]: whether the release upgrader would offer the target at
//!   all, from the Prompt setting under the root and `data/releases.toml`.
//! - [`source`]: whether the Regolith channel and series the system
//!   follows are published for the target, and how the upgrade switches
//!   each Regolith entry off.
//! - [`packages`]: given the target's `Packages` lists, what becomes of
//!   each installed Regolith package, judged once against one fixed view
//!   of the upgraded system.
//! - [`kanshi`]: given the lists and a home, which files of the kanshi
//!   configuration the target's kanshi refuses.
//!
//! Nothing is written and no program is started.

mod kanshi;
mod packages;
mod route;
mod source;

use std::cmp::Ordering;
use std::path::Path;

use doctor_core::{CheckError, Context, ExitStatus, FsError, Severity, dpkg, os_release};
use serde::Serialize;

use crate::apt::{System, installed_series};
use crate::data;

pub use route::Prompt;

/// What `upgrade-check` is asked.
#[derive(Debug, Clone, Copy)]
pub struct Request<'a> {
    /// The target codename.
    pub to: &'a str,
    /// The directory holding the target's `Packages` lists, on the host.
    pub lists: Option<&'a Path>,
}

/// Why no forecast could be made. Both end the run with the usage status.
#[derive(Debug)]
pub enum UpgradeError {
    /// The request does not fit the system, or an argument is wrong.
    Usage(String),
    /// An input could not be read.
    Unreadable(String),
}

impl std::fmt::Display for UpgradeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            UpgradeError::Usage(message) | UpgradeError::Unreadable(message) => {
                f.write_str(message)
            }
        }
    }
}

impl std::error::Error for UpgradeError {}

impl From<FsError> for UpgradeError {
    fn from(error: FsError) -> Self {
        UpgradeError::Unreadable(error.to_string())
    }
}

impl From<CheckError> for UpgradeError {
    fn from(error: CheckError) -> Self {
        UpgradeError::Unreadable(error.to_string())
    }
}

/// The forecast document, members in output order.
#[derive(Debug, Clone, Serialize)]
pub struct Forecast {
    /// Bumped on any incompatible change of this document.
    pub schema_version: u32,
    /// The root, as an absolute host path.
    pub root: String,
    /// The release the system runs.
    pub from: FromRelease,
    /// The target release.
    pub to: ToRelease,
    /// What the release upgrader would offer under the root's Prompt.
    pub upgrader: Upgrader,
    /// The package lists read; `None` without `--lists`.
    pub lists: Option<Lists>,
    /// The verdicts, in document order.
    pub findings: Vec<Verdict>,
    /// Verdicts per severity.
    pub summary: Summary,
}

/// The running release.
#[derive(Debug, Clone, Serialize)]
pub struct FromRelease {
    /// Its codename.
    pub codename: String,
    /// `VERSION_ID` from os-release.
    pub version: Option<String>,
    /// Whether the release table marks it as LTS.
    pub lts: bool,
    /// The resolved Prompt setting.
    pub prompt: Prompt,
    /// The installed Regolith series, such as `3.5`.
    pub regolith: Option<String>,
}

/// The target release.
#[derive(Debug, Clone, Serialize)]
pub struct ToRelease {
    /// Its codename.
    pub codename: String,
    /// Its release number from the table, such as `26.10`.
    pub version: String,
    /// Whether the release table marks it as LTS.
    pub lts: bool,
}

/// The upgrader's offers under the root's Prompt.
#[derive(Debug, Clone, Serialize)]
pub struct Upgrader {
    /// Without development mode.
    pub offers: Option<String>,
    /// In development mode (`do-release-upgrade -d`).
    pub offers_devel: Option<String>,
}

/// The package lists that were read.
#[derive(Debug, Clone, Serialize)]
pub struct Lists {
    /// The directory as given.
    pub directory: String,
    /// The names of the `*_Packages` files, in the byte order they were
    /// read in.
    pub files: Vec<String>,
    /// How many stanzas counted.
    pub stanzas: usize,
}

/// The kinds of verdict, in document order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    /// No upgrade route leads to the target.
    ReleasePath,
    /// The Prompt setting keeps the target away.
    Prompt,
    /// Only the upgrader's development mode offers the target.
    DevelopmentOnly,
    /// The Regolith archive does not publish the entry's channel and
    /// component for the target.
    NoSuite,
    /// The upgrade switches a Regolith entry off.
    SourceDisabled,
    /// A held package with a newer version offered.
    Held,
    /// The lists offer no version of the package.
    NoCandidate,
    /// The newer version cannot be installed in the upgraded view.
    KeptBack,
    /// A dependency of the installed version stops being satisfiable.
    Breaks,
    /// The target's kanshi refuses a file of the kanshi configuration that
    /// the installed kanshi accepts.
    KanshiRefuses,
    /// A dependency only an installed package no list offers satisfies.
    ObsoleteDependency,
    /// Nothing newer is offered; the old build stays.
    Stays,
}

impl Kind {
    /// The severity of every verdict of the kind.
    pub fn severity(self) -> Severity {
        match self {
            Kind::ReleasePath | Kind::NoSuite | Kind::Breaks | Kind::KanshiRefuses => {
                Severity::Error
            }
            Kind::Stays => Severity::Info,
            _ => Severity::Warning,
        }
    }

    /// The kind as it is written in the document.
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::ReleasePath => "release-path",
            Kind::Prompt => "prompt",
            Kind::DevelopmentOnly => "development-only",
            Kind::NoSuite => "no-suite",
            Kind::SourceDisabled => "source-disabled",
            Kind::Held => "held",
            Kind::NoCandidate => "no-candidate",
            Kind::KeptBack => "kept-back",
            Kind::Breaks => "breaks",
            Kind::KanshiRefuses => "kanshi-refuses",
            Kind::ObsoleteDependency => "obsolete-dependency",
            Kind::Stays => "stays",
        }
    }
}

impl std::fmt::Display for Kind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Why a newer version is kept back.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Reason {
    /// A dependency group of the new version cannot be satisfied.
    Unavailable,
    /// The new version clashes with a package of the view.
    Conflict,
}

/// How the upgrade switches a Regolith entry off.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum How {
    /// The file is renamed to `<name>.disabled` and its lines commented
    /// out, because python-apt rejects the entry.
    Renamed,
    /// The entry (converted to deb822 first when it is a one-line entry)
    /// gets `Enabled: no`.
    EnabledNo,
}

/// The package a verdict involves besides its subject.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Dependency {
    /// The package name.
    pub name: String,
    /// The alternative (or conflict declaration) as written.
    pub relation: String,
    /// The name's installed version.
    pub installed: Option<String>,
    /// The name's offered version.
    pub offered: Option<String>,
}

/// What a normal Prompt would offer, for `release-path`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Offered {
    /// Without development mode.
    pub normal: Option<String>,
    /// In development mode.
    pub devel: Option<String>,
}

/// Where a verdict comes from. The path is inside the root, except for
/// a list file, which is named by its file name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Evidence {
    /// The file.
    pub path: String,
    /// The 1-based line.
    pub line: Option<u32>,
    /// A short detail.
    pub note: Option<String>,
}

impl Evidence {
    fn at(path: impl Into<String>, line: u32, note: impl Into<String>) -> Self {
        Evidence {
            path: path.into(),
            line: Some(line),
            note: Some(note.into()),
        }
    }
}

/// One verdict. Members a kind does not use are `None`.
#[derive(Debug, Clone, Serialize)]
pub struct Verdict {
    /// The kind.
    pub kind: Kind,
    /// The kind's severity.
    pub severity: Severity,
    /// The installed Regolith package judged.
    pub package: Option<String>,
    /// Its installed version.
    pub installed: Option<String>,
    /// Its offered version.
    pub candidate: Option<String>,
    /// The other package involved.
    pub dependency: Option<Dependency>,
    /// `kept-back` only.
    pub reason: Option<Reason>,
    /// `no-candidate` only: the replacement `data/packages.toml` names.
    pub replaced_by: Option<String>,
    /// `source-disabled` only.
    pub how: Option<How>,
    /// `release-path` only.
    pub offered: Option<Offered>,
    /// Where it comes from.
    pub evidence: Vec<Evidence>,
    /// For people.
    pub message: String,
}

impl Verdict {
    /// A verdict of `kind` with nothing but its severity and message set.
    fn new(kind: Kind, message: String) -> Self {
        Verdict {
            kind,
            severity: kind.severity(),
            package: None,
            installed: None,
            candidate: None,
            dependency: None,
            reason: None,
            replaced_by: None,
            how: None,
            offered: None,
            evidence: Vec::new(),
            message,
        }
    }

    /// Document order: kind, package (`None` first), dependency name,
    /// leading evidence path and line, then message.
    fn order(&self, other: &Verdict) -> Ordering {
        let dependency = |v: &Verdict| v.dependency.as_ref().map(|d| d.name.clone());
        let lead = |v: &Verdict| v.evidence.first().map(|e| (e.path.clone(), e.line));
        self.kind
            .cmp(&other.kind)
            .then_with(|| self.package.cmp(&other.package))
            .then_with(|| dependency(self).cmp(&dependency(other)))
            .then_with(|| lead(self).cmp(&lead(other)))
            .then_with(|| self.message.cmp(&other.message))
    }
}

/// Verdicts per severity.
#[derive(Debug, Clone, Copy, Default, Serialize)]
pub struct Summary {
    /// Errors.
    pub error: usize,
    /// Warnings.
    pub warning: usize,
    /// Infos.
    pub info: usize,
}

impl Forecast {
    /// 2 with an error, 1 with a warning, 0 otherwise.
    pub fn exit_status(&self) -> ExitStatus {
        if self.summary.error > 0 {
            ExitStatus::Errors
        } else if self.summary.warning > 0 {
            ExitStatus::Warnings
        } else {
            ExitStatus::Clean
        }
    }
}

/// Works out the forecast for the system under the context's root.
pub fn forecast(cx: &Context, request: &Request<'_>) -> Result<Forecast, UpgradeError> {
    let fs = &cx.fs;
    let releases = data::releases();
    let osr = os_release::read(fs)?
        .ok_or_else(|| UpgradeError::Usage("no os-release file under the root".into()))?;
    if osr.id() != "ubuntu" {
        return Err(UpgradeError::Usage(format!(
            "upgrade-check supports Ubuntu only, and this system is {} (ID={})",
            osr.display_name(),
            osr.id()
        )));
    }
    let running = System::from_os_release(&osr)
        .and_then(|s| s.expected)
        .ok_or_else(|| {
            UpgradeError::Usage(format!(
                "the running release's codename cannot be told from {}",
                osr.path
            ))
        })?;
    let target = releases.row(request.to).ok_or_else(|| {
        UpgradeError::Usage(format!(
            "unknown release `{}`; data/releases.toml knows {}",
            request.to,
            known_codenames(releases).join(", ")
        ))
    })?;
    if request.to == running {
        return Err(UpgradeError::Usage(format!(
            "the system already runs {running}"
        )));
    }
    let status = dpkg::read_status(fs)?.unwrap_or_default();
    let native = dpkg::native_architecture(&status);
    let lists = match request.lists {
        Some(dir) => Some(packages::Lists::read(dir, native)?),
        None => None,
    };

    let setting = route::read_prompt(fs)?;
    let mut findings = route::verdicts(releases, &running, request.to, &setting);
    findings.extend(source::verdicts(fs, request.to)?);
    if let Some(lists) = &lists {
        findings.extend(packages::verdicts(&status, lists));
        findings.extend(kanshi::verdicts(cx, lists)?);
    }
    findings.sort_by(Verdict::order);
    let mut summary = Summary::default();
    for verdict in &findings {
        match verdict.severity {
            Severity::Error => summary.error += 1,
            Severity::Warning => summary.warning += 1,
            Severity::Info => summary.info += 1,
        }
    }
    // The root was just read; it reads as given if it went away since.
    let root = std::fs::canonicalize(fs.root()).unwrap_or(fs.root().to_owned());
    Ok(Forecast {
        schema_version: 1,
        root: root.to_string_lossy().into_owned(),
        from: FromRelease {
            version: osr.non_empty("VERSION_ID").map(str::to_owned),
            lts: releases.is_lts(&running),
            prompt: setting.prompt,
            regolith: installed_series(cx)?.map(|(major, minor)| format!("{major}.{minor}")),
            codename: running.clone(),
        },
        to: ToRelease {
            codename: request.to.to_owned(),
            version: target.release(),
            lts: releases.is_lts(request.to),
        },
        upgrader: Upgrader {
            offers: route::offer(releases, &running, setting.prompt, false).map(str::to_owned),
            offers_devel: route::offer(releases, &running, setting.prompt, true).map(str::to_owned),
        },
        lists: lists.map(|l| Lists {
            directory: l.directory,
            files: l.files,
            stanzas: l.stanzas,
        }),
        findings,
        summary,
    })
}

/// Every codename of the release table, each once, in table order.
fn known_codenames(releases: &data::Releases) -> Vec<&str> {
    let mut seen: Vec<&str> = Vec::new();
    for row in releases.rows() {
        if !seen.contains(&row.codename.as_str()) {
            seen.push(&row.codename);
        }
    }
    seen
}

#[cfg(test)]
mod tests;
