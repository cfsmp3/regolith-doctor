//! D-Bus service files: which program D-Bus starts for a well-known name.

use std::collections::BTreeMap;

use super::Inputs;
use super::desktop::KeyFile;
use crate::rootfs::{FsError, RootFs};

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
    /// The line of `Exec=`.
    pub exec_line: Option<u32>,
    /// The value and line of `SystemdService=`, if any.
    pub systemd_service: Option<(String, u32)>,
}

/// The session service directories, in priority order.
pub fn dirs(inputs: &Inputs) -> Vec<String> {
    let mut dirs: Vec<String> = Vec::new();
    dirs.extend(inputs.in_home(".local/share/dbus-1/services"));
    dirs.extend(SYSTEM_DIRS.iter().map(|d| (*d).to_owned()));
    dirs
}

/// Reads one session service file.
pub fn service(fs: &RootFs, path: &str) -> Result<Option<Service>, FsError> {
    let Some(bytes) = fs.read(path)? else {
        return Ok(None);
    };
    let file = KeyFile::parse_group(&bytes, "D-BUS Service");
    let Some(name) = file.get("Name") else {
        return Ok(None);
    };
    let exec = file.get("Exec");
    Ok(Some(Service {
        path: path.to_owned(),
        name: name.value.trim().to_owned(),
        line: name.line,
        program: exec.and_then(|e| e.value.split_whitespace().next().map(str::to_owned)),
        exec_line: exec.map(|e| e.line),
        systemd_service: file
            .get("SystemdService")
            .map(|e| (e.value.trim().to_owned(), e.line)),
    }))
}

/// The service files of `~/.local/share/dbus-1/services`,
/// `/usr/local/share/dbus-1/services` and `/usr/share/dbus-1/services`;
/// for each file name the first directory wins. Sorted by path.
pub fn services(inputs: &Inputs) -> Result<Vec<Service>, FsError> {
    let mut out = Vec::new();
    for (_, path) in service_paths(inputs)?.into_values() {
        out.extend(service(&inputs.fs, &path)?);
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(out)
}

/// The selected services in directory priority and then in file-name order.
pub(super) fn services_in_priority_order(inputs: &Inputs) -> Result<Vec<Service>, FsError> {
    let mut paths: Vec<_> = service_paths(inputs)?.into_values().collect();
    paths.sort_unstable();
    let mut out = Vec::new();
    for (_, path) in paths {
        out.extend(service(&inputs.fs, &path)?);
    }
    Ok(out)
}

fn service_paths(inputs: &Inputs) -> Result<BTreeMap<String, (usize, String)>, FsError> {
    let mut by_name = BTreeMap::new();
    for (priority, dir) in dirs(inputs).iter().enumerate() {
        for name in inputs.fs.read_dir(dir)? {
            if name.ends_with(".service") && !by_name.contains_key(&name) {
                let path = super::join(dir, &name);
                by_name.insert(name, (priority, path));
            }
        }
    }
    Ok(by_name)
}

/// The well-known name of the notification service.
pub const NOTIFICATIONS: &str = "org.freedesktop.Notifications";

#[cfg(test)]
mod tests {
    use super::*;

    use super::super::tests::{read_inputs, sway_tree};

    #[test]
    fn selected_services_keep_path_order_for_callers_outside_activation() {
        let tree = sway_tree();
        let user = "/var/home/u/.local/share/dbus-1/services/n.service";
        let local = "/usr/local/share/dbus-1/services/local.service";
        let shipped = "/usr/share/dbus-1/services/n.service";
        let entry = "[D-BUS Service]\nName=org.freedesktop.Notifications\nExec=dunst\n";
        tree.file(user, entry)
            .file(local, entry)
            .file(shipped, entry);
        let inputs = read_inputs(&tree, Some("/var/home/u"), None);
        let paths = |services: Vec<Service>| {
            services
                .into_iter()
                .map(|service| service.path)
                .collect::<Vec<_>>()
        };
        assert_eq!(paths(services(&inputs).unwrap()), [local, user]);
        assert_eq!(
            paths(services_in_priority_order(&inputs).unwrap()),
            [user, local]
        );
    }

    #[test]
    fn services_by_file_name_the_first_directory_winning() {
        let tree = sway_tree();
        tree.file(
            "/home/u/.local/share/dbus-1/services/n.service",
            "[D-BUS Service]\nName=org.freedesktop.Notifications\nExec=/usr/bin/dunst --startup\n",
        )
        .file(
            "/usr/share/dbus-1/services/n.service",
            "[D-BUS Service]\nName=other\n",
        )
        .file(
            "/usr/share/dbus-1/services/noname.service",
            "[D-BUS Service]\nExec=x\n",
        )
        .file(
            "/usr/local/share/dbus-1/services/noexec.service",
            "[D-BUS Service]\nName= a.b \n",
        )
        .dir("/usr/share/dbus-1/services/dir.service")
        .file("/usr/share/dbus-1/services/readme", "");
        let inputs = read_inputs(&tree, Some("/home/u"), None);
        assert_eq!(
            services(&inputs).unwrap(),
            [
                Service {
                    path: "/home/u/.local/share/dbus-1/services/n.service".into(),
                    name: NOTIFICATIONS.into(),
                    line: 2,
                    program: Some("/usr/bin/dunst".into()),
                    exec_line: Some(3),
                    systemd_service: None,
                },
                Service {
                    path: "/usr/local/share/dbus-1/services/noexec.service".into(),
                    name: "a.b".into(),
                    line: 2,
                    program: None,
                    exec_line: None,
                    systemd_service: None,
                },
            ]
        );
    }
}
