//! D-Bus service files: which program D-Bus starts for a well-known name.

use std::collections::BTreeMap;

use super::Inputs;
use super::desktop::KeyFile;
use crate::rootfs::FsError;

/// The service directories after the user's own, in priority order.
pub const SYSTEM_DIRS: [&str; 2] = [
    "/usr/local/share/dbus-1/services",
    "/usr/share/dbus-1/services",
];

/// A service file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Service {
    /// The file.
    pub path: String,
    /// `Name=`.
    pub name: String,
    /// The line of `Name=`.
    pub line: u32,
    /// The program `Exec=` starts, if any.
    pub program: Option<String>,
}

/// The service files of `~/.local/share/dbus-1/services`,
/// `/usr/local/share/dbus-1/services` and `/usr/share/dbus-1/services`;
/// for each file name the first directory wins. Sorted by path.
pub fn services(inputs: &Inputs) -> Result<Vec<Service>, FsError> {
    let mut dirs: Vec<String> = Vec::new();
    dirs.extend(inputs.in_home(".local/share/dbus-1/services"));
    dirs.extend(SYSTEM_DIRS.iter().map(|d| (*d).to_owned()));
    let mut by_name: BTreeMap<String, String> = BTreeMap::new();
    for dir in &dirs {
        for name in inputs.fs.read_dir(dir)? {
            if name.ends_with(".service") && !by_name.contains_key(&name) {
                by_name.insert(name.clone(), super::join(dir, &name));
            }
        }
    }
    let mut out = Vec::new();
    for path in by_name.into_values() {
        let Some(bytes) = inputs.fs.read(&path)? else {
            continue;
        };
        let file = KeyFile::parse_group(&bytes, "D-BUS Service");
        let Some(name) = file.get("Name") else {
            continue;
        };
        out.push(Service {
            path: path.clone(),
            name: name.value.trim().to_owned(),
            line: name.line,
            program: file
                .get("Exec")
                .and_then(|e| e.value.split_whitespace().next().map(str::to_owned)),
        });
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(out)
}

/// The well-known name of the notification service.
pub const NOTIFICATIONS: &str = "org.freedesktop.Notifications";
