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

#[cfg(test)]
mod tests {
    use super::*;

    use super::super::SPECS;
    use super::super::tests::{read_inputs, sway_tree};

    /// A desktop entry's text with `extra` lines.
    fn entry(extra: &str) -> String {
        format!("[Desktop Entry]\nType=Application\nName=x\nExec=x\n{extra}")
    }

    #[test]
    fn autostart_entries_by_id_with_why_each_does_not_start() {
        let tree = sway_tree();
        tree.file(
            "/home/u/.profile",
            "export XDG_CONFIG_DIRS=/etc/xdg:/etc/xdg\n",
        )
        .file("/home/u/.config/autostart/a.desktop", entry(""))
        .file("/etc/xdg/autostart/a.desktop", entry(""))
        .file(
            "/home/u/.config/autostart/i.desktop",
            "[Desktop Entry]\nType=Link\n",
        )
        .file("/etc/xdg/autostart/i.desktop", entry(""))
        .file(
            "/etc/xdg/autostart/b.desktop",
            entry("X-GNOME-Autostart-enabled=false\n"),
        )
        .file("/etc/xdg/autostart/c.desktop", entry("Hidden=true\n"))
        .file("/etc/xdg/autostart/d.desktop", entry("OnlyShowIn=KDE;\n"))
        .file(
            "/etc/xdg/autostart/e.desktop",
            entry("X-GNOME-HiddenUnderSystemd=true\n"),
        )
        .file(
            "/etc/xdg/autostart/f.desktop",
            entry("X-systemd-skip=true\n"),
        )
        .file(
            "/usr/share/gnome/autostart/g.desktop",
            "[Desktop Entry]\nType=Link\n",
        )
        .file(
            "/etc/xdg/autostart/h.desktop",
            entry("X-GNOME-Autostart-Phase=Initialization\n"),
        )
        .dir("/etc/xdg/autostart/dir.desktop")
        .file("/etc/xdg/autostart/readme", "");
        let inputs = read_inputs(&tree, Some("/home/u"), None);
        let model = SessionModel::build(&inputs, &SPECS[1]).unwrap();
        assert_eq!(
            dirs(&inputs, &model),
            [
                "/home/u/.config/autostart",
                "/usr/local/share/gnome/autostart",
                "/usr/share/gnome/autostart",
                "/etc/xdg/autostart"
            ]
        );
        let items = evaluate(&inputs, &model).unwrap();
        let reasons: Vec<(&str, Option<&str>)> = items
            .iter()
            .map(|i| (i.id.as_str(), i.reason.map(Reason::as_str)))
            .collect();
        assert_eq!(
            reasons,
            [
                ("a.desktop", None),
                ("b.desktop", Some("disabled")),
                ("c.desktop", Some("hidden")),
                ("d.desktop", Some("not-shown")),
                ("e.desktop", Some("hidden-under-systemd")),
                ("f.desktop", Some("systemd-skip")),
                ("g.desktop", Some("ignored")),
                ("h.desktop", Some("ignored")),
                ("i.desktop", None),
            ]
        );
        assert!(items[0].started() && !items[1].started());
        assert_eq!(items[0].shadowed, ["/etc/xdg/autostart/a.desktop"]);
        // An entry that does not load gives way to the next one of its id.
        assert_eq!(items[8].shadowed, ["/home/u/.config/autostart/i.desktop"]);
        assert_eq!(
            items[8].winner.as_ref().map(|w| w.path.as_str()),
            Some("/etc/xdg/autostart/i.desktop")
        );
        assert!(items[6].winner.is_none());
    }

    #[test]
    fn a_try_exec_that_cannot_be_looked_up_is_an_error() {
        let tree = sway_tree();
        tree.link("/loop", "loop")
            .file("/etc/xdg/autostart/x.desktop", entry("TryExec=/loop/x\n"));
        let inputs = read_inputs(&tree, Some("/home/u"), None);
        let model = SessionModel::build(&inputs, &SPECS[1]).unwrap();
        assert!(matches!(
            evaluate(&inputs, &model),
            Err(FsError::TooManyLinks(_))
        ));
    }
}
