//! LOOK-002: an interface key whose effective value is not what the
//! session's look writes, while the flags directory keeps logins from
//! applying the look.

use doctor_core::fix::{Proposal, Reason, Repair};
use doctor_core::look::{INTERFACE, Write};
use doctor_core::{CheckError, FixClass, Session, Severity};

use super::{Looks, NotApplied, resource_evidence};
use crate::settings::look::{Kind, Themes, evaluate_dark};
use crate::settings::{
    World, command_repair, finding, fix_summary, is_locked, merge, note, origin_evidence,
    session_name, set_command, undo_command,
};

/// When the look is applied again.
const NEXT_APPLY: &str = "no login applies the look while ~/.config/regolith3/flags exists; the next `regolith-look refresh` or `regolith-look set` does";

pub(super) fn evaluate(looks: &mut Looks<'_>) -> Result<Vec<Proposal>, CheckError> {
    let flags = [
        looks.has_flags(Session::I3)?,
        looks.has_flags(Session::Sway)?,
    ];
    if !flags.contains(&true) {
        return Ok(Vec::new());
    }
    // LOOK-003 owns color-scheme in the sessions where it reports.
    let dark: Vec<Session> = evaluate_dark(&mut looks.world)?
        .iter()
        .flat_map(|p| p.finding.sessions.clone())
        .collect();
    let world = &looks.world;
    let themes = Themes::new(&world.cx.fs, world.home.as_deref());
    let mut proposals = Vec::new();
    for prediction in &looks.predictions {
        if !flags[usize::from(prediction.session == Session::Sway)] {
            continue;
        }
        let Some(session) = looks.installed(prediction.session) else {
            continue;
        };
        for write in prediction.writes.iter().filter(|w| w.schema == INTERFACE) {
            if write.key == "color-scheme" && dark.contains(&session.session) {
                continue;
            }
            let Some((schema, key)) = world.key(INTERFACE, write.key) else {
                continue;
            };
            let resolved = world.resolve(schema, key, session);
            if resolved.value.same(&write.value) {
                continue;
            }
            // The other session's look, when it writes another value.
            let other: Option<(Session, &Write)> = looks
                .predictions
                .iter()
                .filter(|p| p.session != prediction.session)
                .find_map(|p| Some((p.session, p.get(INTERFACE, write.key)?)))
                .filter(|(_, w)| !w.value.same(&write.value));
            let theme = match write.key {
                "gtk-theme" => Some(Kind::Gtk),
                "icon-theme" => Some(Kind::Icon),
                _ => None,
            };
            let missing = match (theme, write.value.as_str()) {
                (Some(kind), Some(name)) => !themes.installed(kind, name)?,
                _ => false,
            };
            let from_user = World::from_user(&resolved);
            let (severity, situation) = if from_user {
                (
                    Severity::Info,
                    format!(
                        "{INTERFACE} {} is {} in the user's settings, not the look's {}; {NEXT_APPLY}, and replaces it",
                        write.key,
                        resolved.value.print(),
                        write.value.print()
                    ),
                )
            } else {
                (
                    Severity::Warning,
                    format!(
                        "{INTERFACE} {} is {}, not the look's {}: the look never reached GNOME's settings; {NEXT_APPLY}",
                        write.key,
                        resolved.value.print(),
                        write.value.print()
                    ),
                )
            };
            let path = schema.path.as_deref().unwrap_or("/");
            let (message, repair, otherwise) = if is_locked(&resolved, world) {
                (situation, Repair::Refused(Reason::Locked), String::new())
            } else if let Some((other, other_write)) = other {
                (
                    format!(
                        "{situation}; the {} look sets {} instead, so no one value suits both sessions",
                        session_name(other),
                        other_write.value.print()
                    ),
                    Repair::None,
                    format!(
                        "Both sessions share one settings database but their looks disagree on {}: choose the value you want with `gsettings set`, or make the looks agree.",
                        write.key
                    ),
                )
            } else if missing {
                (
                    format!(
                        "{situation}; that {} is not installed",
                        if theme == Some(Kind::Gtk) {
                            "GTK theme"
                        } else {
                            "icon theme"
                        }
                    ),
                    Repair::None,
                    "Install the look's theme first (see LOOK-001), or choose a look whose theme is installed.".to_owned(),
                )
            } else {
                (
                    situation,
                    command_repair(
                        &resolved,
                        world,
                        set_command(schema, path, write.key, &write.value),
                        undo_command(world, schema, path, key),
                    ),
                    String::new(),
                )
            };
            let evidence = vec![
                origin_evidence(
                    &resolved.origin,
                    note(INTERFACE, write.key, &resolved.value),
                ),
                resource_evidence(&write.source),
            ];
            let fix = fix_summary(&repair, &otherwise);
            proposals.push(Proposal {
                finding: finding(
                    NotApplied::ID,
                    severity,
                    FixClass::Guided,
                    &[session.session],
                    message,
                    evidence,
                    fix,
                ),
                repair,
            });
        }
    }
    Ok(merge(proposals))
}
