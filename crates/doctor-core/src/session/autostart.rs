//! What a session starts by itself: gnome-session 50's autostart.
//!
//! Directories, in order: `~/.config/autostart`, `gnome/autostart`
//! beneath each `XDG_DATA_DIRS` entry, `autostart` beneath each
//! `XDG_CONFIG_DIRS` entry, with the session's own lists. Only
//! `*.desktop` files count. Per desktop-file id the first file that GLib
//! loads (its `TryExec` resolving on the session's `PATH`) and whose
//! `X-GNOME-Autostart-Phase` is `Application` (or absent) wins; the
//! others lose. A winner starts unless something disables it, checked in
//! this order: `X-GNOME-Autostart-enabled` false, `Hidden`, the show-in
//! rule, `X-GNOME-HiddenUnderSystemd`, `X-systemd-skip`.
//! `AutostartCondition` is not looked at.

use std::collections::BTreeMap;

use super::desktop::DesktopEntry;
use super::programs;
use super::{DEFAULT_CONFIG_DIRS, DEFAULT_DATA_DIRS, Inputs, SessionModel};
use crate::rootfs::{FileKind, FsError};

/// Why a winning entry does not start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    /// `X-GNOME-Autostart-enabled=false`.
    Disabled,
    /// `Hidden=true`.
    Hidden,
    /// The show-in rule.
    NotShown,
    /// `X-GNOME-HiddenUnderSystemd=true`.
    HiddenUnderSystemd,
    /// `X-systemd-skip=true`.
    SystemdSkip,
    /// No file of the id loads with the `Application` phase.
    Ignored,
}

impl Reason {
    /// The reason's word.
    pub fn as_str(self) -> &'static str {
        match self {
            Reason::Disabled => "disabled",
            Reason::Hidden => "hidden",
            Reason::NotShown => "not-shown",
            Reason::HiddenUnderSystemd => "hidden-under-systemd",
            Reason::SystemdSkip => "systemd-skip",
            Reason::Ignored => "ignored",
        }
    }
}

/// One autostart desktop-file id.
#[derive(Debug, Clone)]
pub struct Item {
    /// The id (`picom.desktop`).
    pub id: String,
    /// The winning file; `None` when no file counts.
    pub winner: Option<DesktopEntry>,
    /// Why it does not start; `None` when it starts.
    pub reason: Option<Reason>,
    /// The other files of the id, in directory order.
    pub shadowed: Vec<String>,
}

impl Item {
    /// Whether the entry starts.
    pub fn started(&self) -> bool {
        self.reason.is_none()
    }
}

/// The autostart directories of a session, in order.
pub fn dirs(inputs: &Inputs, model: &SessionModel) -> Vec<String> {
    let mut dirs: Vec<String> = Vec::new();
    dirs.extend(inputs.in_home(".config/autostart"));
    for dir in model.session_dirs("XDG_DATA_DIRS", DEFAULT_DATA_DIRS) {
        dirs.push(super::join(&dir, "gnome/autostart"));
    }
    for dir in model.session_dirs("XDG_CONFIG_DIRS", DEFAULT_CONFIG_DIRS) {
        dirs.push(super::join(&dir, "autostart"));
    }
    let mut seen = Vec::new();
    dirs.retain(|d| {
        let new = !seen.contains(d);
        seen.push(d.clone());
        new
    });
    dirs
}

/// The session's autostart entries, by id.
pub fn evaluate(inputs: &Inputs, model: &SessionModel) -> Result<Vec<Item>, FsError> {
    let fs = &inputs.fs;
    let path = model.session_path();
    let mut found: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for dir in dirs(inputs, model) {
        for name in fs.read_dir(&dir)? {
            if name.ends_with(".desktop") {
                let file = super::join(&dir, &name);
                if fs.kind(&file)? == FileKind::File {
                    found.entry(name).or_default().push(file);
                }
            }
        }
    }
    let mut items = Vec::new();
    for (id, files) in found {
        let mut winner: Option<DesktopEntry> = None;
        let mut shadowed = Vec::new();
        for file in files {
            if winner.is_some() {
                shadowed.push(file);
                continue;
            }
            let bytes = fs.read(&file)?.unwrap_or_default();
            let entry = DesktopEntry::new(file.clone(), &bytes);
            let loads = loads(inputs, &entry, path.as_deref())?;
            let phase = entry.keys.string("X-GNOME-Autostart-Phase");
            if loads && phase.as_deref().is_none_or(|p| p == "Application") {
                winner = Some(entry);
            } else {
                shadowed.push(file);
            }
        }
        let reason = match &winner {
            None => Some(Reason::Ignored),
            Some(entry) => disabled(entry, &model.desktops),
        };
        items.push(Item {
            id,
            winner,
            reason,
            shadowed,
        });
    }
    Ok(items)
}

/// Whether GLib loads an entry, its `TryExec` resolved on `path`.
pub fn loads(
    inputs: &Inputs,
    entry: &DesktopEntry,
    path: Option<&[String]>,
) -> Result<bool, FsError> {
    let error = std::cell::RefCell::new(None);
    let loads = entry
        .load(
            &|program| match programs::resolve(&inputs.fs, program, path) {
                Ok(r) => r.may_exist(),
                Err(e) => {
                    error.borrow_mut().get_or_insert(e);
                    false
                }
            },
        )
        .is_ok();
    match error.into_inner() {
        Some(e) => Err(e),
        None => Ok(loads),
    }
}

/// Why a winning entry does not start, if it does not.
fn disabled(entry: &DesktopEntry, desktops: &[String]) -> Option<Reason> {
    if entry.keys.boolean("X-GNOME-Autostart-enabled") == Some(false) {
        Some(Reason::Disabled)
    } else if entry.flag("Hidden") {
        Some(Reason::Hidden)
    } else if !entry.shows_in(desktops) {
        Some(Reason::NotShown)
    } else if entry.flag("X-GNOME-HiddenUnderSystemd") {
        Some(Reason::HiddenUnderSystemd)
    } else if entry.flag("X-systemd-skip") {
        Some(Reason::SystemdSkip)
    } else {
        None
    }
}
