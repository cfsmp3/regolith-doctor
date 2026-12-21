//! The two Regolith sessions as their files describe them: whether each is
//! installed, its desktop list (what `XDG_CURRENT_DESKTOP` holds in it)
//! and the GNOME components its gnome-session file requires.

use super::keyfile;
use crate::dpkg;
use crate::finding::Session;
use crate::installed::PackageSystem;
use crate::rootfs::{FsError, RootFs};
use crate::session::SPECS;

/// One Regolith session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionInfo {
    /// Which session.
    pub session: Session,
    /// The session file, as a path inside the root.
    pub desktop_file: &'static str,
    /// Whether the session file exists.
    pub installed: bool,
    /// The desktop list: `DesktopNames` split on `;`, or the launcher's
    /// default when the file or the entry is missing.
    pub desktops: Vec<String>,
    /// The gnome-session file, as a path inside the root.
    pub session_file: &'static str,
    /// Its `RequiredComponents`; empty when the file is missing.
    pub components: Vec<String>,
}

impl SessionInfo {
    /// Whether the gnome-session file requires a component.
    pub fn requires(&self, component: &str) -> bool {
        self.components.iter().any(|c| c == component)
    }
}

/// A `;`-separated list, empty entries left out.
fn list(value: &str) -> Vec<String> {
    value
        .split(';')
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

fn entry(
    fs: &RootFs,
    path: &str,
    group: &str,
    key: &str,
) -> Result<(bool, Option<String>), FsError> {
    let Some(text) = fs.read_to_string(path)? else {
        return Ok((false, None));
    };
    let value = keyfile::parse(&text).and_then(|groups| {
        groups
            .get(group)
            .and_then(|g| g.get(key))
            .map(|e| e.value.clone())
    });
    Ok((true, value))
}

/// The i3 and the sway session, in that order.
pub fn sessions(fs: &RootFs) -> Result<Vec<SessionInfo>, FsError> {
    let mut out = Vec::new();
    let mut packages = None;
    for modern in &SPECS {
        let mut spec = modern;
        if let Some(old) = modern.builtin(fs)? {
            if packages.is_none() {
                packages = Some(if PackageSystem::of(fs)? == PackageSystem::Dpkg {
                    dpkg::read_status(fs)?.unwrap_or_default()
                } else {
                    Vec::new()
                });
            }
            if packages
                .iter()
                .flatten()
                .any(|p| p.name == old.package && p.is_installed())
            {
                spec = old;
            }
        }
        let (installed, names) = entry(fs, spec.session_file, "Desktop Entry", "DesktopNames")?;
        let desktops = names
            .map(|v| list(&v))
            .filter(|l| !l.is_empty())
            .unwrap_or_else(|| {
                spec.default_desktops
                    .iter()
                    .map(|s| (*s).to_owned())
                    .collect()
            });
        let (_, components) = entry(
            fs,
            spec.gnome_session_file,
            "GNOME Session",
            "RequiredComponents",
        )?;
        out.push(SessionInfo {
            session: spec.session,
            desktop_file: spec.session_file,
            installed,
            desktops,
            session_file: spec.gnome_session_file,
            components: components.map(|v| list(&v)).unwrap_or_default(),
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempTree;

    #[test]
    fn builtin_session_files_need_installed_dpkg_packages() {
        let tree = TempTree::new();
        tree.file("/usr/share/xsessions/regolith.desktop", "[Desktop Entry]\nExec=/usr/bin/regolith-session\n")
            .file("/usr/share/wayland-sessions/regolith-sway.desktop", "[Desktop Entry]\nExec=/usr/bin/gnome-session --builtin --session=regolith-wayland\n")
            .file("/usr/share/gnome-session/sessions/regolith.session", "[GNOME Session]\nRequiredComponents=gnome-flashback;i3;\n")
            .file("/usr/share/gnome-session/sessions/regolith-wayland.session", "[GNOME Session]\nRequiredComponents=sway-regolith;\n")
            .file("/var/lib/dpkg/status", "Package: regolith-session-flashback\nStatus: install ok installed\nVersion: 0.9.6-1regolith-jammy\n\nPackage: regolith-session-sway\nStatus: install ok installed\nVersion: 0.9.6-1regolith-jammy\n");
        let fs = RootFs::new(tree.root()).unwrap();
        let installed = sessions(&fs).unwrap();
        let [x11, sway] = installed.as_slice() else {
            panic!("{installed:?}")
        };
        assert!(x11.installed);
        assert_eq!(x11.desktop_file, "/usr/share/xsessions/regolith.desktop");
        assert_eq!(
            x11.session_file,
            "/usr/share/gnome-session/sessions/regolith.session"
        );
        assert_eq!(x11.components, ["gnome-flashback", "i3"]);
        assert!(sway.installed);
        assert_eq!(
            sway.desktop_file,
            "/usr/share/wayland-sessions/regolith-sway.desktop"
        );
        assert_eq!(
            sway.session_file,
            "/usr/share/gnome-session/sessions/regolith-wayland.session"
        );
        assert_eq!(sway.components, ["sway-regolith"]);

        tree.file("/etc/os-release", "ID=fedora\n");
        let rpm = sessions(&fs).unwrap();
        tree.file("/etc/os-release", "ID=ubuntu\n")
            .file("/var/lib/dpkg/status", "");
        assert_eq!(sessions(&fs).unwrap(), rpm);
        for (session, spec) in rpm.iter().zip(&SPECS) {
            assert!(!session.installed);
            assert_eq!(session.desktop_file, spec.session_file);
            assert_eq!(session.session_file, spec.gnome_session_file);
        }
    }
}
