//! The status program the sway bar starts: which i3status-rs, its version
//! and where the version comes from. BAR-006, BAR-007 and the `bar`
//! command share it.
//!
//! - **Which bars.** Every sway `bar {}` block whose `status_command`
//!   starts, as its first word (variables resolved, a leading `~/`
//!   standing for the home), a program named exactly `i3status-rs`, in bar
//!   order. An absolute word is the path as written; a bare word is looked
//!   up on the window manager's `PATH` as the session model computes it
//!   (the lookup LNCH-001 makes for the programs partials start), the
//!   first executable regular file winning. Any other word finds nothing.
//! - **Version.** When an installed package's file list holds the binary's
//!   real path, the package's version gives the release
//!   ([`Version::of_package`]); this reads files only. Otherwise, where
//!   programs may run, the program is asked `--version` (once per command).
//! - **Font.** The bar block's `font` directive as the session resolves
//!   it, or sway's default `pango:monospace`.

use doctor_core::i3status_rs::doctor::{self, Version};
use doctor_core::session::programs::{self, Resolution};
use doctor_core::session::{Inputs, SessionModel, Spec};
use doctor_core::spawn::{self, RunError};
use doctor_core::{CheckError, Context, Session};

use crate::desktop::Desktop;
use crate::wm_view::split_words;

/// The program name that counts.
pub const PROGRAM: &str = "i3status-rs";

/// The font of a sway bar block without a `font` directive.
pub const DEFAULT_FONT: &str = "pango:monospace";

/// Where a version comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VersionSource {
    /// The version of the package owning the binary.
    Package,
    /// The program's own `--version`.
    Program,
}

impl VersionSource {
    /// The word `bar --json` shows.
    pub fn as_str(self) -> &'static str {
        match self {
            VersionSource::Package => "package",
            VersionSource::Program => "program",
        }
    }
}

/// A sway bar that starts i3status-rs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusProgram {
    /// The file of the `bar {}` block.
    pub bar_path: String,
    /// The line the block opens on.
    pub bar_line: u32,
    /// Whether that file is in the home.
    pub user: bool,
    /// The status command's first word, as configured.
    pub command: String,
    /// The executable it resolves to, a path inside the root; `None` when
    /// it resolves to no executable regular file.
    pub path: Option<String>,
    /// The installed package whose file list holds the binary's real path.
    pub package: Option<String>,
    /// The release, when it is known.
    pub version: Option<Version>,
    /// Where the release comes from; `None` when it is not known.
    pub source: Option<VersionSource>,
    /// Whether the command reads a directory of configuration fragments
    /// (`-d`, `-u`, `--conf-dir`, `--user-conf-dir`).
    pub fragments: bool,
    /// The bar's font.
    pub font: String,
}

impl StatusProgram {
    /// Whether the program has `--doctor`: `None` when its version is not
    /// known.
    pub fn has_doctor(&self) -> Option<bool> {
        self.version.map(Version::has_doctor)
    }

    /// Where the version comes from, for people: `the package <name>` or
    /// `--version`.
    pub fn version_origin(&self) -> String {
        match (self.source, &self.package) {
            (Some(VersionSource::Package), Some(package)) => format!("the package {package}"),
            (Some(VersionSource::Program), _) => "--version".to_owned(),
            _ => "nowhere".to_owned(),
        }
    }
}

/// Every sway bar that starts i3status-rs, in bar order, read for `cx`.
pub fn sway_programs(cx: &Context) -> Result<Vec<StatusProgram>, CheckError> {
    status_programs(&mut Desktop::load(cx)?, cx.programs_allowed())
}

/// Every sway bar that starts i3status-rs, in bar order; `allowed` is
/// whether programs may run ([`Context::programs_allowed`]).
pub(crate) fn status_programs(
    desktop: &mut Desktop<'_>,
    allowed: bool,
) -> Result<Vec<StatusProgram>, CheckError> {
    commands(desktop)?
        .into_iter()
        .map(|command| {
            let mut program = command.program;
            version(desktop, &mut program, allowed)?;
            Ok(program)
        })
        .collect()
}

pub(super) struct StatusCommand {
    pub program: StatusProgram,
    pub words: Vec<String>,
    pub text: String,
    pub line: u32,
    pub resource: Option<doctor_core::wm::Origin>,
}

pub(super) fn commands(desktop: &mut Desktop<'_>) -> Result<Vec<StatusCommand>, CheckError> {
    let bars = desktop.wm(Session::Sway)?.bars.clone();
    let mut wm_path: Option<Option<Vec<String>>> = None;
    let mut out = Vec::new();
    for bar in bars {
        let Some(command) = bar.get("status_command") else {
            continue;
        };
        let words = split_words(&command.value);
        let Some(first) = words.first() else {
            continue;
        };
        if first.rsplit('/').next() != Some(PROGRAM) {
            continue;
        }
        let word = match (first.strip_prefix("~/"), desktop.home()) {
            (Some(rest), Some(home)) => doctor_core::session::join(home, rest),
            _ => first.clone(),
        };
        let path = if word.starts_with('/') {
            let path = doctor_core::session::tidy(&word);
            (programs::executable(&desktop.cx.fs, &path)? == Some(true)).then_some(path)
        } else if word.contains('/') {
            None
        } else {
            if wm_path.is_none() {
                wm_path = Some(sway_wm_path(desktop.cx)?);
            }
            let search = wm_path.as_ref().and_then(|p| p.as_deref());
            match programs::resolve(&desktop.cx.fs, &word, search)? {
                Resolution::Found(path) => Some(path),
                Resolution::Missing | Resolution::Unknown => None,
            }
        };
        let font = bar.get("font").map_or_else(
            || DEFAULT_FONT.to_owned(),
            |font| split_words(&font.value).join(" "),
        );
        let program = StatusProgram {
            bar_path: bar.place.path.clone(),
            bar_line: bar.place.line,
            user: bar.place.user,
            command: first.clone(),
            path,
            package: None,
            version: None,
            source: None,
            fragments: doctor::uses_fragments(&words[1..]),
            font,
        };
        out.push(StatusCommand {
            program,
            words,
            text: command.value.clone(),
            line: command.line,
            resource: command.resource.clone(),
        });
    }
    Ok(out)
}

/// The sway session's window manager `PATH`; `None` when it is not known.
fn sway_wm_path(cx: &Context) -> Result<Option<Vec<String>>, CheckError> {
    let inputs = Inputs::read(cx)?;
    Spec::of(Session::Sway).map_or(Ok(None), |spec| {
        Ok(SessionModel::build(&inputs, spec)?.wm_path())
    })
}

/// Fills in the program's package and version, asking the program itself
/// only when `allowed`.
pub(super) fn version(
    desktop: &Desktop<'_>,
    program: &mut StatusProgram,
    allowed: bool,
) -> Result<(), CheckError> {
    let Some(path) = program.path.clone() else {
        return Ok(());
    };
    if let Some((package, version)) = owner(desktop, &path)? {
        program.package = Some(package);
        program.version = version.as_deref().and_then(Version::of_package);
        program.source = program.version.map(|_| VersionSource::Package);
        return Ok(());
    }
    let cx = desktop.cx;
    if !allowed {
        return Ok(());
    }
    let args = doctor::version_args();
    let mut key = vec![path.clone()];
    key.extend(args.iter().cloned());
    let home = desktop.home().map(str::to_owned);
    let output = match cx
        .runs
        .once(key, || spawn::i3status_rs(&path, &args, home.as_deref()))
    {
        Ok(output) => output,
        Err(RunError::Spawn { .. }) => return Ok(()),
        Err(e) => return Err(CheckError::Other(e.to_string())),
    };
    if output.status == Some(0) {
        program.version = Version::of_version_output(&output.stdout);
        program.source = program.version.map(|_| VersionSource::Program);
    }
    Ok(())
}

/// The installed package whose file list holds the file `path` really is
/// (links resolved inside the root, diversions applied), with the
/// package's version.
fn owner(
    desktop: &Desktop<'_>,
    path: &str,
) -> Result<Option<(String, Option<String>)>, CheckError> {
    let fs = &desktop.cx.fs;
    // `path` is an executable file, so it resolves.
    let real = fs.canonical(path)?;
    let set = desktop.set()?;
    let files = set.files(fs, |_| true)?;
    for (index, package) in set.packages().iter().enumerate() {
        for listed in files.of(index) {
            let on_disk = files.diversions().locate(listed, package.name());
            if real.as_deref() == Some(std::path::Path::new(on_disk)) {
                return Ok(Some((
                    package.name().to_owned(),
                    package.stanza.version.clone(),
                )));
            }
        }
    }
    Ok(None)
}
