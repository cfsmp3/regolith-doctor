//! Layered systemd configuration for logind and sleep policy.
//!
//! The main file is the first `systemd/logind.conf` under `/etc`, `/run`,
//! `/usr/local/lib` and `/usr/lib`. Drop-ins are the `*.conf` files of
//! `systemd/logind.conf.d` in the same four directories, applied in file
//! name order across all of them; a file of the same name in a directory
//! of higher priority replaces the lower one, and a link to `/dev/null`
//! masks the name. Only assignments in `[Login]` count; the last valid one
//! wins, and an invalid value leaves the previous one in force.

use std::collections::BTreeMap;

use doctor_core::session::join;
use doctor_core::{Evidence, FileKind, FsError, RootFs};

use super::units::links_to_null;

/// The configuration directories, highest priority first.
const DIRS: [&str; 4] = ["/etc", "/run", "/usr/local/lib", "/usr/lib"];

/// Actions accepted by logind's key and lid settings.
pub(super) const ACTIONS: [&str; 13] = [
    "ignore",
    "poweroff",
    "reboot",
    "halt",
    "kexec",
    "suspend",
    "hibernate",
    "hybrid-sleep",
    "suspend-then-hibernate",
    "sleep",
    "lock",
    "factory-reset",
    "secure-attention-key",
];

/// The actions that put the machine to sleep.
const SLEEPS: [&str; 5] = [
    "suspend",
    "hibernate",
    "hybrid-sleep",
    "suspend-then-hibernate",
    "sleep",
];

/// Whether an action puts the machine to sleep.
pub(super) fn sleeps(action: &str) -> bool {
    SLEEPS.contains(&action)
}

/// The lid keys.
pub(super) const LID: &str = "HandleLidSwitch";
pub(super) const LID_AC: &str = "HandleLidSwitchExternalPower";
pub(super) const LID_DOCKED: &str = "HandleLidSwitchDocked";

/// An assignment in force.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Assignment {
    /// The setting's value.
    pub value: String,
    /// The file.
    pub path: String,
    /// The line.
    pub line: u32,
}

impl Assignment {
    pub fn evidence(&self) -> Evidence {
        Evidence::file(&self.path).at_line(self.line)
    }
}

/// The lid keys set by a valid assignment, by key.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Lid {
    pub set: BTreeMap<&'static str, Assignment>,
}

impl Lid {
    /// The effective action of a key, with its assignment when one set it:
    /// `suspend` for the lid and `ignore` when docked by default. The
    /// external-power action follows the lid's unless a valid assignment
    /// sets it.
    pub fn action(&self, key: &str) -> (String, Option<&Assignment>) {
        if let Some(a) = self.set.get(key) {
            return (a.value.clone(), Some(a));
        }
        match key {
            LID_DOCKED => ("ignore".into(), None),
            LID_AC => (self.action(LID).0, None),
            _ => ("suspend".into(), None),
        }
    }
}

/// The files that make up the configuration, in the order they apply.
fn files(fs: &RootFs, config: &str) -> Result<Vec<String>, FsError> {
    let mut out = Vec::new();
    let main = format!("systemd/{config}");
    for dir in DIRS {
        let path = join(dir, &main);
        if !fs.entry_exists(&path)? {
            continue;
        }
        if !links_to_null(fs, &path)? && fs.kind(&path)? == FileKind::File {
            out.push(path);
        }
        break;
    }
    let mut dropins: BTreeMap<String, Option<String>> = BTreeMap::new();
    let dropin_dir = format!("{main}.d");
    for dir in DIRS {
        let folder = join(dir, &dropin_dir);
        for name in fs.read_dir(&folder)? {
            if !name.ends_with(".conf") || dropins.contains_key(&name) {
                continue;
            }
            let path = join(&folder, &name);
            if links_to_null(fs, &path)? {
                dropins.insert(name, None);
            } else if fs.kind(&path)? == FileKind::File {
                dropins.insert(name, Some(path));
            }
        }
    }
    out.extend(dropins.into_values().flatten());
    Ok(out)
}

/// Reads the lid keys from the layered configuration.
pub(super) fn read(fs: &RootFs) -> Result<Lid, FsError> {
    Ok(Lid {
        set: assignments(
            fs,
            "logind.conf",
            "Login",
            &[LID, LID_AC, LID_DOCKED],
            |value| ACTIONS.contains(&value),
        )?,
    })
}

/// The last valid assignment of each selected key in a section.
pub(super) fn assignments(
    fs: &RootFs,
    config: &str,
    wanted_section: &str,
    keys: &[&'static str],
    valid: impl Fn(&str) -> bool,
) -> Result<BTreeMap<&'static str, Assignment>, FsError> {
    let mut result = BTreeMap::new();
    for path in files(fs, config)? {
        let text = fs.read_to_string(&path)?.unwrap_or_default();
        let mut in_section = false;
        for (index, line) in text.lines().enumerate() {
            let line = line.trim();
            if line.is_empty() || line.starts_with(['#', ';']) {
                continue;
            }
            if line.starts_with('[') && line.ends_with(']') {
                in_section = &line[1..line.len() - 1] == wanted_section;
                continue;
            }
            if !in_section {
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let key = key.trim();
            let value = value.trim();
            let Some(key) = keys.iter().copied().find(|k| *k == key) else {
                continue;
            };
            if !valid(value) {
                continue;
            }
            result.insert(
                key,
                Assignment {
                    value: value.to_owned(),
                    path: path.clone(),
                    line: index as u32 + 1,
                },
            );
        }
    }
    Ok(result)
}
