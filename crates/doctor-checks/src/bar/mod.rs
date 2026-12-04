//! The bar checks: what i3xrocks loads on X11 (BAR-001), programs the
//! blocks start (BAR-002), battery and network devices they watch (BAR-003)
//! and the i3status-rs configuration and doubled bars (BAR-005).
//!
//! The models the checks share, also behind the `bar` command:
//!
//! - **i3:** the effective `wm.bar.status_command` resource, when it has the
//!   shipped `i3xrocks -u DIR -d DIR` form, read by
//!   [`doctor_core::i3xrocks`]; any other command is not modelled.
//! - **sway:** the configuration named by the effective
//!   `wm.bar.status_config` resource, judged by
//!   [`doctor_core::i3status_rs`].

mod config;
mod devices;
mod files;
mod programs;

use doctor_core::i3status_rs::StatusConfig;
use doctor_core::i3xrocks::{self, Bar};
use doctor_core::resources::Resources;
use doctor_core::{CheckError, FsError, RootFs, Session};

use crate::desktop::{Desktop, desktop_checks};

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
    let name = resources.value_or("wm.bar.status_config", STATUS_CONFIG);
    let name = match (name.strip_prefix("~/"), home) {
        (Some(rest), Some(home)) => format!("{}/{rest}", home.trim_end_matches('/')),
        _ => name.to_owned(),
    };
    StatusConfig::load(fs, &name, home)
}

impl Desktop<'_> {
    fn i3_bar(&self) -> Result<Option<I3Bar>, CheckError> {
        Ok(i3_bar(&self.cx.fs, &self.resources, self.home())?)
    }

    fn sway_bar(&self) -> Result<StatusConfig, CheckError> {
        Ok(sway_bar(&self.cx.fs, &self.resources, self.home())?)
    }
}

const I3: &[Session] = &[Session::I3];
const BOTH: &[Session] = &[Session::I3, Session::Sway];

desktop_checks! {
    /// BAR-001: what the X11 bar loads. See `docs/checks/BAR-001.md`.
    BarFiles = Bar 1, Auto, I3, files: true, commands: false, "i3xrocks conf.d files the parser mishandles", files::evaluate;
    /// BAR-002: programs the bar's blocks start. See
    /// `docs/checks/BAR-002.md`.
    BarPrograms = Bar 2, ReportOnly, BOTH, files: false, commands: false, "A bar block needs a command or package that is missing", programs::evaluate;
    /// BAR-003: devices the bar's blocks watch. See
    /// `docs/checks/BAR-003.md`.
    BarDevices = Bar 3, Guided, BOTH, files: true, commands: false, "A bar block points at hardware that is not there", devices::evaluate;
    /// BAR-005: the Wayland bar's configuration and doubled bars. See
    /// `docs/checks/BAR-005.md`.
    BarConfig = Bar 5, Guided, BOTH, files: false, commands: true, "Bar settings changed by copying the bar partial instead of using resources", config::evaluate;
}
