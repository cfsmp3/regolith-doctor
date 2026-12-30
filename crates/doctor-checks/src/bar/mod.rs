//! The bar checks: what i3xrocks loads on X11 (BAR-001), programs the
//! blocks start (BAR-002), battery and network devices they watch
//! (BAR-003), the i3status-rs configuration and doubled bars (BAR-005),
//! what the sway bar's own i3status-rs reports (BAR-006) and an
//! i3status-rs too old to report anything (BAR-007).
//!
//! The models the checks share, also behind the `bar` command:
//!
//! - **i3:** the effective `wm.bar.status_command` resource, when it has the
//!   shipped `i3xrocks -u DIR -d DIR` form, read by
//!   [`doctor_core::i3xrocks`]; any other command is not modelled.
//! - **sway:** the configuration named by the effective
//!   `wm.bar.status_config` resource, judged by
//!   [`doctor_core::i3status_rs`], and the i3status-rs the bars start
//!   ([`program`]).
//!
//! The checks judge a model only when a `bar {}` block of the session's
//! configuration runs it: on i3 a status command with the same i3xrocks
//! folders, on sway one that starts i3status-rs. A configuration without
//! such a block (a user root configuration that leaves out the shipped bar
//! partial, with another bar started by an `exec` line or none) never runs
//! those blocks.

mod config;
mod devices;
mod doctor;
mod external;
mod files;
mod model;

pub(crate) use model::brightness_block;
pub mod program;
mod programs;
pub(crate) mod scripts;

pub(crate) use programs::guard_allows;
pub(crate) use programs::substitute;
#[cfg(test)]
mod tests;
mod version;

use doctor_core::i3status_rs::{Block, StatusConfig};
use doctor_core::i3xrocks::{self, Bar};
use doctor_core::resources::Resources;
use doctor_core::{Check, CheckError, Evidence, FsError, RootFs, Session};

pub use doctor::BarDoctor;
use program::StatusProgram;

use crate::desktop::{Desktop, at, desktop_checks};
use crate::wm_view::split_words;

/// The default of `wm.bar.status_command` in the i3 session.
pub const I3_STATUS_COMMAND: &str =
    "i3xrocks -u ~/.config/regolith3/i3xrocks/conf.d -d /usr/share/i3xrocks/conf.d";

/// The default of `wm.bar.status_config` in the sway session.
pub const STATUS_CONFIG: &str = "/etc/regolith/i3status-rust/config.toml";

/// The shipped bar partial of each session.
pub(crate) fn shipped_bar_partial(session: Session) -> &'static str {
    match session {
        Session::Sway => "/usr/share/regolith/sway/config.d/70_bar_i3status-rs",
        _ => "/usr/share/regolith/i3/config.d/70_bar",
    }
}

/// The X11 bar: its command and what it loads.
#[derive(Debug, Clone)]
pub struct I3Bar {
    /// The effective status command.
    pub command: String,
    /// What i3xrocks loads.
    pub bar: Bar,
}

/// Reads the X11 bar; `None` when its command is not in the shipped form.
pub fn i3_bar(
    fs: &RootFs,
    resources: &Resources,
    home: Option<&str>,
) -> Result<Option<I3Bar>, FsError> {
    let command = resources.value_or("wm.bar.status_command", I3_STATUS_COMMAND);
    let Some((user, package)) = i3xrocks::folders(command, home) else {
        return Ok(None);
    };
    Ok(Some(I3Bar {
        command: command.to_owned(),
        bar: Bar::load(fs, &user, &package)?,
    }))
}

/// Reads the Wayland bar's configuration.
pub fn sway_bar(
    fs: &RootFs,
    resources: &Resources,
    home: Option<&str>,
) -> Result<StatusConfig, FsError> {
    StatusConfig::load(fs, &sway_bar_name(resources, home), home)
}

fn sway_bar_name(resources: &Resources, home: Option<&str>) -> String {
    let name = resources.value_or("wm.bar.status_config", STATUS_CONFIG);
    match (name.strip_prefix("~/"), home) {
        (Some(rest), Some(home)) => format!("{}/{rest}", home.trim_end_matches('/')),
        _ => name.to_owned(),
    }
}

/// Whether a bar's status command starts i3status-rs: its first word
/// names a program called exactly `i3status-rs`.
fn starts_i3status_rs(command: &str) -> bool {
    split_words(command)
        .first()
        .is_some_and(|word| word.rsplit('/').next() == Some(program::PROGRAM))
}

impl Desktop<'_> {
    /// The X11 bar, when a `bar {}` block of the i3 configuration runs its
    /// command (the same i3xrocks folders). A configuration without such a
    /// block, such as a user root configuration that leaves out the
    /// shipped bar partial and starts another bar, never runs these
    /// blocks, so they are not judged. Without a root configuration
    /// nothing tells, and the bar is judged.
    pub(crate) fn i3_bar(&mut self) -> Result<Option<I3Bar>, CheckError> {
        let Some(model) = i3_bar(&self.cx.fs, self.resources(Session::I3), self.home())? else {
            return Ok(None);
        };
        let home = self.home.clone();
        let folders = i3xrocks::folders(&model.command, home.as_deref());
        Ok(self.i3_bar_runs(folders)?.then_some(model))
    }

    fn i3_bar_runs(&mut self, folders: Option<(String, String)>) -> Result<bool, CheckError> {
        let home = self.home.clone();
        let config = self.wm(Session::I3)?;
        Ok(!config.read
            || config.bars.iter().any(|bar| {
                bar.get("status_command")
                    .is_some_and(|c| i3xrocks::folders(&c.value, home.as_deref()) == folders)
            }))
    }

    fn sway_bar(&self) -> Result<StatusConfig, CheckError> {
        Ok(sway_bar(
            &self.cx.fs,
            self.resources(Session::Sway),
            self.home(),
        )?)
    }

    pub(crate) fn sway_bar_declarations(&self) -> Result<Vec<Block>, CheckError> {
        let home = self.home();
        let name = sway_bar_name(self.resources(Session::Sway), home);
        Ok(StatusConfig::declared_blocks(&self.cx.fs, &name, home)?)
    }

    /// Whether a `bar {}` block of the sway configuration starts
    /// i3status-rs, so that the Wayland bar's configuration is read; as
    /// for [`Desktop::i3_bar`], without a root configuration it counts as
    /// read.
    fn sway_bar_runs(&mut self) -> Result<bool, CheckError> {
        let config = self.wm(Session::Sway)?;
        Ok(!config.read
            || config.bars.iter().any(|bar| {
                bar.get("status_command")
                    .is_some_and(|c| starts_i3status_rs(&c.value))
            }))
    }
}

/// The bars whose blocks are in effect: each session's model when the
/// session is installed, its model applies (the shipped i3xrocks command;
/// an i3status-rs configuration that loads) and a `bar {}` block of its
/// configuration runs it (or it has no root configuration).
pub(crate) struct BarModels {
    /// The X11 bar.
    pub i3: Option<I3Bar>,
    /// The Wayland bar's configuration.
    pub sway: Option<StatusConfig>,
}

impl BarModels {
    /// The sessions whose bar is in effect, i3 first.
    pub(crate) fn sessions(&self) -> Vec<Session> {
        let mut sessions = Vec::new();
        if self.i3.is_some() {
            sessions.push(Session::I3);
        }
        if self.sway.is_some() {
            sessions.push(Session::Sway);
        }
        sessions
    }
}

impl Desktop<'_> {
    /// The bars in effect (see [`BarModels`]).
    pub(crate) fn bar_models(&mut self) -> Result<BarModels, CheckError> {
        let i3 = if self.installed(Session::I3) {
            self.i3_bar()?
        } else {
            None
        };
        let sway = if self.installed(Session::Sway) && self.sway_bar_runs()? {
            let config = self.sway_bar()?;
            let loaded = matches!(config.outcome, doctor_core::i3status_rs::Outcome::Loaded);
            (loaded && config.path.is_some()).then_some(config)
        } else {
            None
        };
        Ok(BarModels { i3, sway })
    }
}

/// The evidence for the bar block that starts a status program: the
/// shipped sway bar partial, or the block itself with its line.
fn launch_evidence(program: &StatusProgram) -> Evidence {
    let partial = shipped_bar_partial(Session::Sway);
    if program.bar_path == partial {
        at(
            partial,
            None,
            "the shipped bar partial starting i3status-rs",
        )
    } else if program.user {
        at(
            &program.bar_path,
            Some(program.bar_line),
            "a user bar block starting i3status-rs",
        )
    } else {
        at(
            &program.bar_path,
            Some(program.bar_line),
            "the bar block starting i3status-rs",
        )
    }
}

/// The bar checks that ask the bar's own status program.
pub fn program_checks() -> Vec<Box<dyn Check>> {
    vec![Box::new(BarDoctor)]
}

const I3: &[Session] = &[Session::I3];
const SWAY: &[Session] = &[Session::Sway];
const BOTH: &[Session] = &[Session::I3, Session::Sway];

desktop_checks! {
    /// BAR-001: what the X11 bar loads. See `docs/checks/BAR-001.md`.
    BarFiles = Bar 1, Auto, I3, files: true, commands: false, "i3xrocks conf.d files the parser mishandles", model::evaluate_files;
    /// BAR-002: programs the bar's blocks start. See
    /// `docs/checks/BAR-002.md`.
    BarPrograms = Bar 2, ReportOnly, BOTH, files: false, commands: false, "A bar block needs a command or package that is missing", programs::evaluate;
    /// BAR-003: devices the bar's blocks watch. See
    /// `docs/checks/BAR-003.md`.
    BarDevices = Bar 3, Guided, BOTH, files: true, commands: false, "A bar block points at hardware that is not there", devices::evaluate;
    /// BAR-005: the Wayland bar's configuration and doubled bars. See
    /// `docs/checks/BAR-005.md`.
    BarConfig = Bar 5, Guided, BOTH, files: false, commands: true, "Bar settings changed by copying the bar partial instead of using resources", config::evaluate;
    /// BAR-007: an i3status-rs older than 0.40.0, without `--doctor`. See
    /// `docs/checks/BAR-007.md`.
    BarVersion = Bar 7, Guided, SWAY, files: false, commands: false, "The sway bar's i3status-rs is too old to have a doctor", version::evaluate;
    /// BAR-008: shipped blocks a layered i3xrocks shows again. See
    /// `docs/checks/BAR-008.md`.
    BarReturns = Bar 8, Auto, I3, files: true, commands: false, "Shipped blocks return in the layered X11 bar", model::evaluate_returns;
    /// BAR-009: i3status-rs fragments skipped or never read. See
    /// `docs/checks/BAR-009.md`.
    BarFragments = Bar 9, ReportOnly, SWAY, files: false, commands: false, "Fragments the sway bar cannot read or ignores", model::evaluate_fragments;
    /// BAR-010: a shared block one session's bar hides or changes. See
    /// `docs/checks/BAR-010.md`.
    BarParity = Bar 10, ReportOnly, BOTH, files: false, commands: false, "A shared bar block is hidden or changed in one session", model::evaluate_parity;
    /// BAR-011: a time format only one bar uses. See
    /// `docs/checks/BAR-011.md`.
    BarTime = Bar 11, ReportOnly, BOTH, files: false, commands: false, "A time format reaches only one bar", model::evaluate_time;
    /// BAR-012: a third-party bar next to the shipped one, or the same bar
    /// twice. See `docs/checks/BAR-012.md`.
    BarDuplicates = Bar 12, ReportOnly, BOTH, files: false, commands: false, "A third-party bar is drawn next to the shipped bar or started twice", external::evaluate_duplicates;
    /// BAR-013: a third-party bar the session cannot host. See
    /// `docs/checks/BAR-013.md`.
    BarCompatibility = Bar 13, ReportOnly, BOTH, files: false, commands: false, "A third-party bar cannot run or dock in the session", external::evaluate_compatibility;
    /// BAR-014: a third-party bar whose configuration cannot be loaded.
    /// See `docs/checks/BAR-014.md`.
    BarLoad = Bar 14, ReportOnly, BOTH, files: false, commands: false, "A third-party bar's configuration cannot be loaded", external::evaluate_load;
    /// BAR-015: bar parts written for another compositor, or a tray the
    /// shipped bar holds. See `docs/checks/BAR-015.md`.
    BarComponents = Bar 15, ReportOnly, BOTH, files: false, commands: false, "A third-party bar uses parts that stay empty in the session", external::evaluate_components;
}
