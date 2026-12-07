//! Who can own `org.freedesktop.Notifications` in a session: D-Bus
//! service files that declare it, started autostart entries whose program
//! is a known notification daemon, and Regolith's own daemon, which a
//! rofication partial starts when it is installed: `82_rofication-ilia`
//! (regolith-wm-rofication-ilia) in both sessions, `82_rofication`
//! (regolith-i3-rofication) in i3 only. Rofication ships no service file,
//! so a notification sent before the window manager starts it activates
//! another daemon, which keeps the name.

use super::autostart::Item;
use super::{Inputs, dbus};
use crate::Session;
use crate::rootfs::{FileKind, FsError};

/// Programs that are notification daemons.
pub const DAEMONS: [&str; 4] = ["dunst", "mako", "xfce4-notifyd", "notify-osd"];

/// The partial that starts Regolith's own daemon in both sessions
/// (regolith-wm-rofication-ilia, the default).
pub const ROFICATION_PARTIAL: &str = "/usr/share/regolith/common/config.d/82_rofication-ilia";

/// The i3-only partial of regolith-i3-rofication (rofi's viewer), which
/// starts the same daemon; it conflicts with the ilia one.
pub const ROFICATION_I3_PARTIAL: &str = "/usr/share/regolith/i3/config.d/82_rofication";

/// The partials that start Regolith's daemon in `session`.
pub fn rofication_partials(session: Session) -> &'static [&'static str] {
    match session {
        Session::I3 => &[ROFICATION_PARTIAL, ROFICATION_I3_PARTIAL],
        Session::Sway => &[ROFICATION_PARTIAL],
        Session::Gnome => &[],
    }
}

/// Regolith's notification daemon.
pub const ROFICATION: &str = "rofication-daemon";

/// Where a candidate comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// A D-Bus service file.
    Service,
    /// A started autostart entry.
    Autostart,
    /// Regolith's partial.
    Partial,
}

impl Source {
    /// The source's word.
    pub fn as_str(self) -> &'static str {
        match self {
            Source::Service => "service",
            Source::Autostart => "autostart",
            Source::Partial => "partial",
        }
    }
}

/// A candidate owner of the notification name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    /// Where it comes from.
    pub source: Source,
    /// The file naming it.
    pub path: String,
    /// The program.
    pub name: String,
    /// The `Name=` line of a service file.
    pub line: Option<u32>,
    /// The desktop-file id of an autostart entry.
    pub id: Option<String>,
}

/// The base name of a program path.
pub fn base(program: &str) -> &str {
    program.rsplit('/').next().unwrap_or_default()
}

/// A session's candidates, sorted by path; `autostart` is the session's
/// autostart entries.
pub fn candidates(
    inputs: &Inputs,
    session: Session,
    autostart: &[Item],
) -> Result<Vec<Candidate>, FsError> {
    let mut out: Vec<Candidate> = dbus::services(inputs)?
        .into_iter()
        .filter(|s| s.name == dbus::NOTIFICATIONS)
        .map(|s| Candidate {
            source: Source::Service,
            name: s
                .program
                .as_deref()
                .map(base)
                .unwrap_or_default()
                .to_owned(),
            path: s.path,
            line: Some(s.line),
            id: None,
        })
        .collect();
    for item in autostart.iter().filter(|i| i.started()) {
        let Some(entry) = &item.winner else {
            continue;
        };
        let Some(program) = entry.program() else {
            continue;
        };
        if DAEMONS.contains(&base(&program)) {
            out.push(Candidate {
                source: Source::Autostart,
                path: entry.path.clone(),
                name: base(&program).to_owned(),
                line: None,
                id: Some(item.id.clone()),
            });
        }
    }
    for partial in rofication_partials(session) {
        if inputs.fs.kind(partial)? == FileKind::File {
            out.push(Candidate {
                source: Source::Partial,
                path: (*partial).to_owned(),
                name: ROFICATION.to_owned(),
                line: None,
                id: None,
            });
        }
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    use super::super::autostart;
    use super::super::tests::{read_inputs, sway_tree};
    use super::super::{SPECS, SessionModel};

    #[test]
    fn notification_daemons_from_services_autostart_and_partials() {
        let tree = sway_tree();
        tree.file(
            "/usr/share/dbus-1/services/n.service",
            "[D-BUS Service]\nName=org.freedesktop.Notifications\nExec=/usr/bin/mako\n",
        )
        .file(
            "/usr/share/dbus-1/services/m.service",
            "[D-BUS Service]\nName=org.freedesktop.Notifications\n",
        )
        .file(
            "/usr/share/dbus-1/services/o.service",
            "[D-BUS Service]\nName=org.other\nExec=x\n",
        )
        .file(
            "/etc/xdg/autostart/dunst.desktop",
            "[Desktop Entry]\nType=Application\nExec=/usr/bin/dunst\n",
        )
        .file(
            "/etc/xdg/autostart/noexec.desktop",
            "[Desktop Entry]\nType=Application\n",
        )
        .file(
            "/etc/xdg/autostart/other.desktop",
            "[Desktop Entry]\nType=Application\nExec=picom\n",
        )
        .file(
            "/etc/xdg/autostart/off.desktop",
            "[Desktop Entry]\nType=Application\nExec=dunst\nHidden=true\n",
        )
        .file(ROFICATION_PARTIAL, "");
        let inputs = read_inputs(&tree, Some("/home/u"), None);
        let model = SessionModel::build(&inputs, &SPECS[1]).unwrap();
        let items = autostart::evaluate(&inputs, &model).unwrap();
        let found = candidates(&inputs, Session::Sway, &items).unwrap();
        let summary: Vec<(&str, &str, &str, Option<u32>)> = found
            .iter()
            .map(|c| (c.source.as_str(), c.path.as_str(), c.name.as_str(), c.line))
            .collect();
        assert_eq!(
            summary,
            [
                (
                    "autostart",
                    "/etc/xdg/autostart/dunst.desktop",
                    "dunst",
                    None
                ),
                (
                    "service",
                    "/usr/share/dbus-1/services/m.service",
                    "",
                    Some(2)
                ),
                (
                    "service",
                    "/usr/share/dbus-1/services/n.service",
                    "mako",
                    Some(2)
                ),
                ("partial", ROFICATION_PARTIAL, ROFICATION, None),
            ]
        );
        assert_eq!(found[0].id.as_deref(), Some("dunst.desktop"));
        // The i3 session also has its own partial; GNOME has none.
        assert_eq!(rofication_partials(Session::I3).len(), 2);
        assert!(rofication_partials(Session::Gnome).is_empty());
        assert_eq!(base("/usr/bin/dunst"), "dunst");
    }

    #[test]
    fn an_autostart_item_without_a_winner_is_passed_over() {
        let tree = sway_tree();
        let inputs = read_inputs(&tree, Some("/home/u"), None);
        let item = autostart::Item {
            id: "x.desktop".into(),
            winner: None,
            reason: None,
            shadowed: Vec::new(),
        };
        assert!(
            candidates(&inputs, Session::I3, &[item])
                .unwrap()
                .is_empty()
        );
    }
}
