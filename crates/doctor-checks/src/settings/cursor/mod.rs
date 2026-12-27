//! Cursor settings as read by the X11 and sway sessions.

use doctor_core::fix::{Proposal, Reason, Repair};
use doctor_core::gsettings::{Origin, Resolved, SessionInfo};
use doctor_core::gvariant::Value;
use doctor_core::{CheckError, Evidence, FixClass, RootFs, Session, Severity};

use crate::desktop::Desktop;
use crate::input::gate;
use crate::session::input_methods::marker;

use super::{
    INTERFACE, SeatCursor, World, command_repair, finding, fix_summary, is_locked, note,
    origin_evidence, set_command, undo_command,
};

pub(super) mod assets;
pub(super) mod environment;
pub(super) mod resources;
mod search;

const THEME: &str = "cursor-theme";
const SIZE: &str = "cursor-size";
const SCALE: &str = "scaling-factor";
const SEAT_DEFAULT: i32 = 24;

pub(crate) fn has_marker(fs: &RootFs, path: &str, needle: &[u8]) -> bool {
    fs.stat(path)
        .ok()
        .flatten()
        .is_some_and(|stat| stat.mode & 0o444 != 0)
        && marker(fs, path, needle).is_ok_and(|present| present == Some(true))
}

fn resolved(world: &World<'_>, session: &SessionInfo, name: &str) -> Option<Resolved> {
    let (schema, key) = world.key(INTERFACE, name)?;
    Some(world.resolve(schema, key, session))
}

fn cursor_evidence(name: &str, value: &Resolved) -> Evidence {
    let mut evidence = origin_evidence(&value.origin, note(INTERFACE, name, &value.value));
    evidence.layer = Some(match &value.origin {
        Origin::User { .. } => "user database".into(),
        Origin::Database { .. } => "profile database".into(),
        Origin::Override {
            desktop: Some(desktop),
            ..
        } => format!("{desktop} override"),
        Origin::Override { desktop: None, .. } => "schema override".into(),
        Origin::Default { .. } => "schema default".into(),
    });
    evidence
}

fn size(value: &Value) -> Option<i32> {
    match value {
        Value::Int32(size) => Some(*size),
        _ => None,
    }
}

fn scale(world: &World<'_>, session: &SessionInfo) -> u32 {
    match resolved(world, session, SCALE).map(|value| value.value) {
        Some(Value::Uint32(scale)) => scale,
        _ => 0,
    }
}

fn size_matches(written: i64, gnome: i32, scale: u32) -> bool {
    let gnome = i64::from(gnome);
    if scale == 0 {
        (1..=3).any(|factor| written == gnome * factor)
    } else {
        written == gnome * i64::from(scale)
    }
}

/// A source and its comparisons. Merge repeated observations of that
/// source, while retaining the GNOME value from every affected session.
struct SourceFinding {
    kind: &'static str,
    severity: Severity,
    sources: Vec<Evidence>,
    message: String,
    sessions: Vec<Session>,
    gnome: Vec<Evidence>,
}

impl SourceFinding {
    fn add(
        out: &mut Vec<Self>,
        kind: &'static str,
        severity: Severity,
        source: Evidence,
        message: String,
        session: Session,
        gnome: Evidence,
    ) {
        if let Some(row) = out.iter_mut().find(|row| {
            row.kind == kind
                && row.sources[0].path == source.path
                && row.sources[0].line == source.line
        }) {
            if !row.sources.contains(&source) {
                row.sources.push(source);
            }
            if !row.sessions.contains(&session) {
                row.sessions.push(session);
            }
            if !row.gnome.contains(&gnome) {
                row.gnome.push(gnome);
            }
        } else {
            out.push(Self {
                kind,
                severity,
                sources: vec![source],
                message,
                sessions: vec![session],
                gnome: vec![gnome],
            });
        }
    }

    fn proposal(self, id: doctor_core::CheckId) -> Proposal {
        report(
            id,
            self.severity,
            &self.sessions,
            self.message,
            self.kind,
            self.sources,
            self.gnome,
        )
    }
}

fn report(
    id: doctor_core::CheckId,
    severity: Severity,
    sessions: &[Session],
    message: String,
    kind: &str,
    sources: impl IntoIterator<Item = Evidence>,
    gnome: Vec<Evidence>,
) -> Proposal {
    let mut finding = doctor_core::Finding::new(id, severity, message)
        .with_sessions(sessions)
        .with_evidence(Evidence::default().with_note(kind));
    for evidence in sources.into_iter().chain(gnome) {
        finding = finding.with_evidence(evidence);
    }
    Proposal {
        finding,
        repair: Repair::None,
    }
}

pub(super) fn seat(world: &mut World<'_>) -> Result<Vec<Proposal>, CheckError> {
    let Some(session) = world
        .installed()
        .find(|session| session.session == Session::Sway)
    else {
        return Ok(Vec::new());
    };
    let (Some((schema, theme_key)), Some((_, size_key))) =
        (world.key(INTERFACE, THEME), world.key(INTERFACE, SIZE))
    else {
        return Ok(Vec::new());
    };
    let theme = world.resolve(schema, theme_key, session);
    let cursor_size = world.resolve(schema, size_key, session);
    let (Some(old_theme), Some(old_size)) = (theme.value.as_str(), size(&cursor_size.value)) else {
        return Ok(Vec::new());
    };
    let mut desktop = Desktop::load(world.cx)?;
    if !gate::mirrors_cursor(&desktop)? {
        return Ok(Vec::new());
    }
    let path = schema.path.as_deref().unwrap_or("/");
    Ok(desktop.wm(Session::Sway)?.seat_cursors.iter().filter(|seat| seat.place.user).filter_map(|seat| {
        let wanted_size = seat.size.unwrap_or(SEAT_DEFAULT);
        if seat.theme == old_theme && wanted_size == old_size {
            return None;
        }
        let mut command = set_command(schema, path, THEME, &Value::String(seat.theme.clone()));
        let mut undo = undo_command(world, schema, path, theme_key);
        let changes_size = seat.size.is_some_and(|size| size != old_size);
        if changes_size {
            command.push_str(" && ");
            command.push_str(&set_command(schema, path, SIZE, &Value::Int32(wanted_size)));
            undo.push_str(" && ");
            undo.push_str(&undo_command(world, schema, path, size_key));
        }
        let repair = if changes_size && is_locked(&cursor_size, world) {
            Repair::Refused(Reason::Locked)
        } else {
            command_repair(&theme, world, command, undo)
        };
        let fix = format!(
            "{} Setting GNOME's choice makes both sessions use the requested cursor.",
            fix_summary(&repair, "Use the GNOME cursor settings for both sessions.")
        );
        Some(Proposal {
            finding: finding(
                SeatCursor::ID, Severity::Warning, FixClass::Guided, &[Session::Sway],
                "This seat cursor lasts until regolith-inputd next sends GNOME's cursor settings, at startup, on a settings change or shortly after a sway reload.".into(),
                vec![
                    Evidence::file(&seat.place.path).at_line(seat.place.line).with_note("overridden"),
                    Evidence::file(&seat.place.path).at_line(seat.place.line).with_note(&seat.written),
                    cursor_evidence(THEME, &theme),
                    cursor_evidence(SIZE, &cursor_size),
                ],
                fix,
            ),
            repair,
        })
    }).collect())
}

#[cfg(test)]
mod tests {
    use super::size_matches;
    use super::*;

    #[test]
    fn automatic_scale_accepts_three_multiples() {
        for value in [24, 48, 72] {
            assert!(size_matches(value, 24, 0));
        }
        for value in [23, 32, 96] {
            assert!(!size_matches(value, 24, 0));
        }
        assert!(size_matches(64, 32, 2));
        assert!(!size_matches(64, 32, 1));
    }

    #[test]
    fn a_shared_source_keeps_each_distinct_observation_once() {
        let mut rows = Vec::new();
        for (session, written, choice) in [
            (Session::I3, "Xcursor.theme: Missing", "Adwaita"),
            (Session::Sway, "Xcursor.theme: Missing", "Breeze"),
            (Session::Sway, "Xcursor.theme: Missing-Sway", "Breeze"),
        ] {
            SourceFinding::add(
                &mut rows,
                "not-installed",
                Severity::Warning,
                Evidence::file("/home/user/.Xresources")
                    .at_line(2)
                    .with_note(written),
                "Cursor theme is missing".into(),
                session,
                Evidence::default().with_note(choice),
            );
        }
        assert_eq!(rows.len(), 1);
        let row = &rows[0];
        assert_eq!(row.sessions, [Session::I3, Session::Sway]);
        assert_eq!(row.sources.len(), 2);
        assert_eq!(row.gnome.len(), 2);
    }
}
