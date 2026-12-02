//! The two Regolith sessions as their files describe them: whether each is
//! installed, its desktop list (what `XDG_CURRENT_DESKTOP` holds in it)
//! and the GNOME components its gnome-session file requires.

use super::keyfile;
use crate::finding::Session;
use crate::rootfs::{FsError, RootFs};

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

struct Layout {
    session: Session,
    desktop_file: &'static str,
    session_file: &'static str,
    default_desktops: &'static [&'static str],
}

const LAYOUTS: [Layout; 2] = [
    Layout {
        session: Session::I3,
        desktop_file: "/usr/share/xsessions/regolith-x11.desktop",
        session_file: "/usr/share/gnome-session/sessions/regolith-x11.session",
        default_desktops: &["Regolith", "GNOME-Flashback", "GNOME"],
    },
    Layout {
        session: Session::Sway,
        desktop_file: "/usr/share/wayland-sessions/regolith-wayland.desktop",
        session_file: "/usr/share/gnome-session/sessions/regolith-wayland.session",
        default_desktops: &["Regolith-Wayland", "GNOME", "sway"],
    },
];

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
    for layout in &LAYOUTS {
        let (installed, names) = entry(fs, layout.desktop_file, "Desktop Entry", "DesktopNames")?;
        let desktops = names
            .map(|v| list(&v))
            .filter(|l| !l.is_empty())
            .unwrap_or_else(|| {
                layout
                    .default_desktops
                    .iter()
                    .map(|s| (*s).to_owned())
                    .collect()
            });
        let (_, components) = entry(
            fs,
            layout.session_file,
            "GNOME Session",
            "RequiredComponents",
        )?;
        out.push(SessionInfo {
            session: layout.session,
            desktop_file: layout.desktop_file,
            installed,
            desktops,
            session_file: layout.session_file,
            components: components.map(|v| list(&v)).unwrap_or_default(),
        });
    }
    Ok(out)
}
