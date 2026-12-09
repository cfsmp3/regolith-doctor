//! CFG-015: the running window manager configuration is older than the
//! files: a loaded file changed or was deleted since, or the files now
//! select another root configuration than the one it was started with.

use doctor_core::fix::{Proposal, Repair, SessionAction};
use doctor_core::probe::view::{self, LoadedConfig};
use doctor_core::wm::{Wm, lines};
use doctor_core::xres::catalogue::root_config;
use doctor_core::xres::session::HomeFiles;
use doctor_core::{CheckError, FileKind, Finding, FixClass, Severity};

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

/// Compares loaded contents with a file under the root: as stored, or as
/// `reads` turns the file's bytes into the text the window manager keeps.
pub(crate) fn on_disk(
    live: &Live<'_>,
    path: &str,
    loaded: &str,
    reads: fn(&[u8]) -> Vec<u8>,
) -> OnDisk {
    match live.cx.fs.read(path) {
        Ok(Some(bytes)) if bytes == loaded.as_bytes() || reads(&bytes) == loaded.as_bytes() => {
            OnDisk::Same
        }
        Ok(Some(_)) => OnDisk::Changed,
        Ok(None) => match live.cx.fs.kind(path) {
            Ok(FileKind::Missing) => OnDisk::Gone,
            _ => OnDisk::Unknown,
        },
        Err(_) => OnDisk::Unknown,
    }
}

/// i3 reports a file's contents as stored.
fn as_stored(bytes: &[u8]) -> Vec<u8> {
    bytes.to_vec()
}

/// The text sway keeps of its root configuration and reports: the file
/// with its continued lines joined (each backslash at the end of a line
/// dropped with the newline after it, see [`lines::logical`]).
fn as_sway_reads(bytes: &[u8]) -> Vec<u8> {
    let mut text = Vec::with_capacity(bytes.len());
    for line in lines::logical(bytes, Wm::Sway) {
        text.extend_from_slice(line.text.as_bytes());
        if bytes.get(line.range.end) == Some(&b'\n') {
            text.push(b'\n');
        }
    }
    text
}

pub(crate) fn stale(live: &Live<'_>) -> Result<Vec<Proposal>, CheckError> {
    let Some(config) = view::config(live.probes, live.session) else {
        return Ok(Vec::new());
    };
    let wm = live.session;
    let switched = switched_root(live, &config);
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
            match on_disk(live, &path, &text, as_sway_reads) {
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
                match on_disk(live, &file.path, &file.raw, as_stored) {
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
    let mut out: Vec<Proposal> = findings
        .into_iter()
        .map(|finding: Finding| Proposal {
            finding: finding.with_fix(
                RunningConfig::FIX_CLASS,
                format!("Reload {wm} so that it reads its configuration again; the doctor does it in the running session."),
            ),
            repair: Repair::Action(action.clone()),
        })
        .collect();
    out.extend(switched);
    Ok(out)
}

/// The root configuration the running window manager was started with,
/// when the files now select the other one of Regolith's two: the user's
/// `~/.config/regolith3/<session>/config` and `/etc/regolith/<session>/config`.
/// A reload reads the root it was started with again, so only a new session
/// switches. A root Regolith does not select is not judged here, nor a
/// loaded root that is gone (reported above).
fn switched_root(live: &Live<'_>, config: &LoadedConfig) -> Option<Proposal> {
    let loaded = match config {
        LoadedConfig::Root(_) => view::version(live.probes)?.loaded_config_file_name?,
        LoadedConfig::Files(files) => files.first()?.path.clone(),
    };
    let home = live.home()?;
    let session_dir = if live.session == doctor_core::Session::Sway {
        "sway"
    } else {
        "i3"
    };
    let user = format!("{home}/.config/regolith3/{session_dir}/config");
    let shipped = format!("/etc/regolith/{session_dir}/config");
    if loaded != user && loaded != shipped {
        return None;
    }
    if live.cx.fs.kind(&loaded).ok()? == FileKind::Missing {
        return None;
    }
    let selected = root_config(&live.cx.fs, Some(&HomeFiles::new(&home)), live.session);
    if selected == loaded {
        return None;
    }
    let wm = live.session;
    let finding = live
        .finding(
            RunningConfig::ID,
            Severity::Warning,
            format!(
                "{wm} runs {loaded} as its root configuration, but the files now select {selected}; {wm} reads it only when the session starts again"
            ),
        )
        .with_evidence(at(&selected, None))
        .with_fix(
            FixClass::ReportOnly,
            format!(
                "Log out and log in again: a reload or restart of {wm} reads {loaded} again."
            ),
        );
    Some(Proposal::manual(finding))
}
