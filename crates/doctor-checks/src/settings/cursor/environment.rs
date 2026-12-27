//! Cursor variables as seen by the session and the window manager.

use doctor_core::fix::Proposal;
use doctor_core::session::env::{Origin, Var};
use doctor_core::{CheckError, Evidence, Session, Severity};

use crate::desktop::Desktop;
use crate::input::gate;
use crate::session;

use super::super::{CursorEnvironment, World};
use super::{SIZE, SourceFinding, THEME, cursor_evidence, resolved, scale, size, size_matches};

fn kind(
    session: Session,
    session_scope: bool,
    key: &str,
    seat_theme: bool,
) -> (&'static str, Severity) {
    if session == Session::Sway && !session_scope && (key == SIZE || seat_theme) {
        ("replaced", Severity::Info)
    } else {
        ("disagrees", Severity::Warning)
    }
}

fn effective(var: Option<&Var>) -> Option<(&str, &Origin)> {
    let var = var?;
    Some((var.value.text()?, var.last()?))
}

pub(in super::super) fn evaluate(world: &mut World<'_>) -> Result<Vec<Proposal>, CheckError> {
    if world.installed().next().is_none() {
        return Ok(Vec::new());
    }
    let sessions = session::World::read(world.cx)?;
    let mut out = Vec::new();
    for setting_session in world.installed() {
        let session = setting_session.session;
        let Some(model) = sessions
            .models
            .iter()
            .find(|model| model.spec.session == session)
        else {
            continue;
        };
        let env = &model.env;
        let session_theme = env.session.get("XCURSOR_THEME");
        let wm_theme = env.window_manager.get("XCURSOR_THEME");
        let seat_theme =
            if session == Session::Sway && wm_theme.is_some() && wm_theme != session_theme {
                let mut desktop = Desktop::load(world.cx)?;
                gate::mirrors_cursor(&desktop)?
                    || desktop
                        .wm(Session::Sway)?
                        .seat_cursors
                        .iter()
                        .any(|seat| seat.place.user)
            } else {
                false
            };
        for (key, name) in [(THEME, "XCURSOR_THEME"), (SIZE, "XCURSOR_SIZE")] {
            let Some(gnome) = resolved(world, setting_session, key) else {
                continue;
            };
            let session_value = effective(env.session.get(name));
            let wm_value = effective(env.window_manager.get(name))
                .filter(|value| Some(*value) != session_value);
            for (assignment, session_scope) in [(session_value, true), (wm_value, false)] {
                let Some((written, origin)) = assignment else {
                    continue;
                };
                let Some(path) = &origin.path else { continue };
                let differs = if key == THEME {
                    gnome.value.as_str().is_some_and(|choice| choice != written)
                } else {
                    let Some(size) = size(&gnome.value) else {
                        continue;
                    };
                    let factor = if session == Session::I3 {
                        scale(world, setting_session)
                    } else {
                        1
                    };
                    !written
                        .parse::<i64>()
                        .is_ok_and(|value| size_matches(value, size, factor))
                };
                if !differs {
                    continue;
                }
                let (kind, severity) = kind(session, session_scope, key, seat_theme);
                let note = format!("{name}={written}");
                let mut source = Evidence::file(path).with_note(&note);
                if let Some(line) = origin.line {
                    source = source.at_line(line);
                }
                let message = if kind == "replaced" {
                    format!(
                        "sway replaces {note} with the seat cursor setting for the programs it starts."
                    )
                } else {
                    format!(
                        "{note} differs from GNOME's cursor choice for programs that inherit this assignment."
                    )
                };
                SourceFinding::add(
                    &mut out,
                    kind,
                    severity,
                    source,
                    message,
                    session,
                    cursor_evidence(key, &gnome),
                );
            }
        }
    }
    Ok(out
        .into_iter()
        .map(|row| row.proposal(CursorEnvironment::ID))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replacement_requires_the_sway_window_manager_scope_and_a_seat_value() {
        assert_eq!(kind(Session::Sway, false, SIZE, false).0, "replaced");
        assert_eq!(kind(Session::Sway, false, THEME, true).0, "replaced");
        assert_eq!(kind(Session::Sway, false, THEME, false).0, "disagrees");
        assert_eq!(kind(Session::Sway, true, THEME, true).0, "disagrees");
        assert_eq!(kind(Session::I3, false, SIZE, true).0, "disagrees");
    }
}
