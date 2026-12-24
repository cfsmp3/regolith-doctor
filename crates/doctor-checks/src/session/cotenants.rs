//! SES-013: another desktop's programs start in the Regolith session from
//! autostart: a second window manager (i3 refuses to start next to one),
//! docks, panels and desktop-icon windows that cover the tiled windows, and
//! a second night-light program next to GNOME's.

use doctor_core::fix::{Proposal, Repair};
use doctor_core::gsettings::{self, Settings};
use doctor_core::gvariant::Value;
use doctor_core::session::autostart::Item;
use doctor_core::{CheckError, Evidence, Finding, FixClass, Session, Severity};

use super::compositor::{hide, started_program};
use super::{Cotenants, Grouped, World, finding, the_sessions};

/// X11 window managers of other desktops: with one running, i3 exits with
/// "Another window manager seems to be running".
pub(super) const WINDOW_MANAGERS: [&str; 10] = [
    "marco", "metacity", "xfwm4", "openbox", "kwin_x11", "kwin", "muffin", "mutter", "fluxbox",
    "icewm",
];

/// Docks, panels and desktop-icon windows of other desktops: they reserve
/// screen space or lie over the tiled windows.
pub(super) const DOCKS: [&str; 10] = [
    "plank",
    "cairo-dock",
    "latte-dock",
    "tint2",
    "xfce4-panel",
    "mate-panel",
    "lxpanel",
    "lxqt-panel",
    "nemo-desktop",
    "xfdesktop",
];

/// Night-light programs that set the gamma ramp themselves.
pub(super) const NIGHT_LIGHTS: [&str; 4] = [
    "redshift",
    "redshift-gtk",
    "gammastep",
    "gammastep-indicator",
];

/// GNOME's night light, which gsd-color applies in the i3 session.
const NIGHT_LIGHT_KEY: &str = "/org/gnome/settings-daemon/plugins/color/night-light-enabled";

/// What kind of co-tenant a program is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    WindowManager,
    Dock,
    NightLight,
}

pub(super) fn run(world: &World) -> Result<Vec<Finding>, CheckError> {
    Ok(fixes(world)?.into_iter().map(|p| p.finding).collect())
}

/// Whether GNOME's night light runs in the i3 session: the session requires
/// gsd-color and the user turned night light on.
fn gnome_night_light(world: &World) -> Result<bool, CheckError> {
    let fs = &world.inputs.fs;
    let color = gsettings::session::sessions(fs)?
        .iter()
        .any(|s| s.session == Session::I3 && s.requires("org.gnome.SettingsDaemon.Color"));
    if !color {
        return Ok(false);
    }
    let settings = Settings::load(fs, world.inputs.home.as_deref())?;
    Ok(settings.user_value(NIGHT_LIGHT_KEY) == Some(Value::Bool(true)))
}

/// SES-013 with its fixes: each entry is hidden for the user, as COMP-002
/// hides a second compositor.
pub(super) fn fixes(world: &World) -> Result<Vec<Proposal>, CheckError> {
    let night_light = gnome_night_light(world)?;
    let mut grouped: Grouped<String, (Item, String, Kind)> = Grouped::new();
    for (session, items) in world.autostart()? {
        for item in items {
            let Some(program) = started_program(&item) else {
                continue;
            };
            let kind = if WINDOW_MANAGERS.contains(&program.as_str()) {
                Kind::WindowManager
            } else if DOCKS.contains(&program.as_str()) {
                Kind::Dock
            } else if NIGHT_LIGHTS.contains(&program.as_str()) {
                Kind::NightLight
            } else {
                continue;
            };
            // An X11 window manager and GNOME's night light only matter in i3.
            if kind != Kind::Dock && session != Session::I3 {
                continue;
            }
            if kind == Kind::NightLight && !night_light {
                continue;
            }
            grouped.add(item.id.clone(), session, (item, program, kind));
        }
    }
    let mut out = Vec::new();
    for (id, sessions, (item, program, kind)) in grouped.into_iter() {
        let path = item
            .winner
            .as_ref()
            .map(|e| e.path.clone())
            .unwrap_or_default();
        let during = the_sessions(&sessions);
        let (severity, message) = match kind {
            Kind::WindowManager => (
                Severity::Error,
                format!(
                    "The autostart entry {path} starts {program}, another desktop's window manager, in {during}: i3 refuses to run next to it and the session ends"
                ),
            ),
            Kind::Dock => (
                Severity::Warning,
                format!(
                    "The autostart entry {path} starts {program}, another desktop's dock, panel or desktop window, in {during}, where it covers or pushes aside the tiled windows"
                ),
            ),
            Kind::NightLight => (
                Severity::Warning,
                format!(
                    "The autostart entry {path} starts {program} in {during}, where GNOME's night light is also on: the two set the screen's colour in turn and it flickers"
                ),
            ),
        };
        let (repair, class, summary) = match hide(world, &item)? {
            Some((edit, target)) => (
                Repair::Edits(vec![edit]),
                Cotenants::FIX_CLASS,
                match kind {
                    Kind::NightLight => format!(
                        "Create {target} with Hidden=true, which hides {id} for you, or turn GNOME's night light off and keep {program}."
                    ),
                    _ => format!("Create {target} with Hidden=true, which hides {id} for you."),
                },
            ),
            None => (
                Repair::None,
                FixClass::Guided,
                format!(
                    "Hide {id} for the user: put Hidden=true in a working ~/.config/autostart/{id}."
                ),
            ),
        };
        out.push(Proposal {
            finding: finding(
                Cotenants::ID,
                severity,
                &sessions,
                message,
                vec![Evidence::file(&path)],
                class,
                summary,
            ),
            repair,
        });
    }
    Ok(out)
}
