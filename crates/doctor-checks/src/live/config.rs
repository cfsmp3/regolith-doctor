//! CFG-015: the running window manager configuration is older than the
//! files.

use doctor_core::fix::{Proposal, Repair, SessionAction};
use doctor_core::probe::view::{self, LoadedConfig};
use doctor_core::{CheckError, FileKind, Finding, Severity};

use super::{Live, RunningConfig, at};

/// How a loaded file compares with the file under the root now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OnDisk {
    /// The bytes are the same.
    Same,
    /// The bytes differ.
    Changed,
    /// The file is gone.
    Gone,
    /// It cannot be read, or is not a file.
    Unknown,
}

/// Compares loaded contents with a file under the root.
pub(crate) fn on_disk(live: &Live<'_>, path: &str, loaded: &str) -> OnDisk {
    match live.cx.fs.read(path) {
        Ok(Some(bytes)) if bytes == loaded.as_bytes() => OnDisk::Same,
        Ok(Some(_)) => OnDisk::Changed,
        Ok(None) => match live.cx.fs.kind(path) {
            Ok(FileKind::Missing) => OnDisk::Gone,
            _ => OnDisk::Unknown,
        },
        Err(_) => OnDisk::Unknown,
    }
}

pub(crate) fn stale(live: &Live<'_>) -> Result<Vec<Proposal>, CheckError> {
    let Some(config) = view::config(live.probes, live.session) else {
        return Ok(Vec::new());
    };
    let wm = live.session;
    let mut findings = Vec::new();
    let mut add = |path: &str, message: String| {
        findings.push(
            live.finding(RunningConfig::ID, Severity::Warning, message)
                .with_evidence(at(path, None)),
        );
    };
    match config {
        LoadedConfig::Root(text) => {
            let Some(path) = view::version(live.probes).and_then(|v| v.loaded_config_file_name)
            else {
                return Ok(Vec::new());
            };
            match on_disk(live, &path, &text) {
                OnDisk::Changed => add(
                    &path,
                    format!(
                        "{path} changed after {wm} loaded it; {wm} still runs the old configuration"
                    ),
                ),
                OnDisk::Gone => add(
                    &path,
                    format!("{path} was deleted after {wm} loaded it; {wm} still runs it"),
                ),
                OnDisk::Same | OnDisk::Unknown => {}
            }
        }
        LoadedConfig::Files(files) => {
            for file in &files {
                match on_disk(live, &file.path, &file.raw) {
                    OnDisk::Changed => add(
                        &file.path,
                        format!(
                            "{} changed after {wm} loaded it; {wm} still runs the old contents",
                            file.path
                        ),
                    ),
                    OnDisk::Gone => add(
                        &file.path,
                        format!(
                            "{} was deleted after {wm} loaded it; {wm} still runs its contents",
                            file.path
                        ),
                    ),
                    OnDisk::Same | OnDisk::Unknown => {}
                }
            }
            // A file the include lines name but i3 does not list is not
            // necessarily unread: i3 leaves out of the list every file
            // whose parse reported an error, and a duplicate binding
            // counts as one for each file read after it.
        }
    }
    let action = SessionAction::reload(live.session, live.socket());
    Ok(findings
        .into_iter()
        .map(|finding: Finding| Proposal {
            finding: finding.with_fix(
                RunningConfig::FIX_CLASS,
                format!("Reload {wm} so that it reads its configuration again; the doctor does it in the running session."),
            ),
            repair: Repair::Action(action.clone()),
        })
        .collect())
}
