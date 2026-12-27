//! The last cursor resource definition read by each X server.

use doctor_core::fix::Proposal;
use doctor_core::session::join;
use doctor_core::xres::cpp::{self, Options};
use doctor_core::xres::db::{self, Database, Definition, Grammar};
use doctor_core::xres::session::{self, HomeFiles};
use doctor_core::{CheckError, Evidence, RootFs, Session, Severity};

use crate::session::{self as session_checks, xwayland};

use super::super::look::{Kind, Themes};
use super::super::{CursorResources, World};
use super::{
    SIZE, SourceFinding, THEME, cursor_evidence, has_marker, resolved, scale, size, size_matches,
};

const THEME_RESOURCE: &[u8] = b"Xcursor.theme";
const SIZE_RESOURCE: &[u8] = b"Xcursor.size";

pub(super) fn waits(fs: &RootFs) -> bool {
    has_marker(fs, "/usr/bin/regolith-session-x11", b"wait_for_xsettings")
}

#[derive(Default)]
pub(super) struct Definitions {
    pub(super) theme: Option<Definition>,
    pub(super) size: Option<Definition>,
}

impl Definitions {
    fn from_lookup(mut lookup: impl FnMut(&[u8]) -> Option<Definition>) -> Self {
        Self {
            theme: lookup(THEME_RESOURCE),
            size: lookup(SIZE_RESOURCE),
        }
    }
}

fn xrdb(fs: &RootFs, path: &str, options: &Options, db: &mut Database) {
    if let Some(output) = cpp::preprocess(fs, path, options) {
        db.merge(&db::parse(&output, Grammar::Xrdb).definitions);
    }
}

pub(super) fn x11(fs: &RootFs, home: Option<&HomeFiles>, waits: bool) -> Definitions {
    let resolved = session::resolve(fs, home, Session::I3);
    let mut defaults = Database::default();
    if let Some(home) = home.filter(|_| waits) {
        xrdb(
            fs,
            &join(&home.home, ".Xdefaults"),
            &xwayland::resource_options(&resolved.layers),
            &mut defaults,
        );
    }
    Definitions::from_lookup(|key| {
        resolved
            .db
            .get(key)
            .or_else(|| defaults.get(key))
            .map(|entry| entry.definition.clone())
    })
}

fn sway(fs: &RootFs, home: Option<&HomeFiles>, resolved: &session::Resolved) -> Definitions {
    let mut db = Database::default();
    let options = xwayland::resource_options(&resolved.layers);
    if let Some(home) = home {
        for path in [
            join(&home.home, ".Xdefaults"),
            home.xresources(),
            home.user_file(),
        ] {
            xrdb(fs, &path, &options, &mut db);
        }
    }
    if let Some(folder) = &resolved.look().folder {
        xrdb(fs, &join(folder, "root"), &options, &mut db);
    }
    Definitions::from_lookup(|key| db.get(key).map(|entry| entry.definition.clone()))
}

pub(super) fn text(definition: &Definition) -> Option<&str> {
    std::str::from_utf8(&definition.value).ok()
}

fn classification(
    key: &str,
    theme_installed: bool,
    differs: bool,
    session: Session,
) -> Option<(&'static str, Severity)> {
    match (key, theme_installed, differs, session) {
        (THEME, false, _, _) => Some(("not-installed", Severity::Warning)),
        (_, _, true, Session::I3) => Some(("disagrees", Severity::Warning)),
        (_, _, true, Session::Sway) => Some(("x11-only", Severity::Info)),
        _ => None,
    }
}

pub(in super::super) fn evaluate(world: &mut World<'_>) -> Result<Vec<Proposal>, CheckError> {
    let fs = &world.cx.fs;
    let home = world.home.as_deref().map(HomeFiles::new);
    let themes = Themes::new(fs, world.home.as_deref());
    let mut out = Vec::new();
    let waits = waits(fs);
    for session in world.installed() {
        let (lines, outcome) = match session.session {
            Session::I3 => {
                let outcome = if waits {
                    "This line wins at login until GNOME next changes the cursor, font or scale settings"
                } else {
                    "On systemd-managed login, GNOME replaces this value for later programs, but i3's root and frame cursors keep it until i3 restarts"
                };
                (x11(fs, home.as_ref(), waits), outcome)
            }
            Session::Sway => {
                let modeled = session::resolve(fs, home.as_ref(), Session::Sway);
                let lines = sway(fs, home.as_ref(), &modeled);
                if lines.theme.is_none() && lines.size.is_none() {
                    continue;
                }
                let session_world = session_checks::World::read(world.cx)?;
                let outcome = if xwayland::resource_loader(
                    &session_world,
                    home.as_ref(),
                    &modeled.layers,
                )? {
                    "The Xwayland resource loader passes this value on to X11 programs started in sway"
                } else {
                    "The resource loader is inactive, so X11 programs in sway follow GNOME and this line has no effect in sway"
                };
                (lines, outcome)
            }
            Session::Gnome => continue,
        };
        for (key, line) in [(THEME, lines.theme), (SIZE, lines.size)] {
            let (Some(line), Some(gnome)) = (line, resolved(world, session, key)) else {
                continue;
            };
            let Some(written) = text(&line) else { continue };
            let (installed, differs) = if key == THEME {
                let Some(name) = gnome.value.as_str() else {
                    continue;
                };
                (themes.installed(Kind::Cursor, written)?, written != name)
            } else {
                let (Ok(written), Some(gnome)) = (written.parse::<i64>(), size(&gnome.value))
                else {
                    continue;
                };
                let factor = if session.session == Session::I3 {
                    scale(world, session)
                } else {
                    1
                };
                (true, !size_matches(written, gnome, factor))
            };
            let Some((kind, severity)) = classification(key, installed, differs, session.session)
            else {
                continue;
            };
            let name = String::from_utf8_lossy(&line.name);
            let message = if kind == "not-installed" {
                format!(
                    "{name} names a cursor theme directory that is not installed: {written:?}. Use the directory name of an installed theme."
                )
            } else {
                format!("{name} differs from GNOME's cursor setting. {outcome}.")
            };
            SourceFinding::add(
                &mut out,
                kind,
                severity,
                Evidence::file(&line.path)
                    .at_line(line.line)
                    .with_note(format!("{name}: {written}")),
                message,
                session.session,
                cursor_evidence(key, &gnome),
            );
        }
    }
    Ok(out
        .into_iter()
        .map(|row| row.proposal(CursorResources::ID))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uninstalled_theme_excludes_disagreement_without_suppressing_size() {
        for session in [Session::I3, Session::Sway] {
            assert_eq!(
                classification(THEME, false, true, session).unwrap().0,
                "not-installed"
            );
            assert_eq!(
                classification(THEME, false, false, session).unwrap().0,
                "not-installed"
            );
        }
        assert_eq!(
            classification(SIZE, true, true, Session::I3).unwrap().0,
            "disagrees"
        );
        assert_eq!(
            classification(SIZE, true, true, Session::Sway).unwrap().0,
            "x11-only"
        );
    }
}
