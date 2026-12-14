//! LOOK-006: a plain GNOME session that shows the values Regolith's look
//! wrote into the settings database both kinds of session share.

use doctor_core::fix::Proposal;
use doctor_core::gsettings::{Layers, keyfile};
use doctor_core::gvariant::Value;
use doctor_core::look::{BACKGROUND, BACKGROUND_KEYS, INTERFACE, INTERFACE_STEPS, Write};
use doctor_core::{CheckError, Evidence, FileKind, FixClass, RootFs, Session, Severity};

use super::{GnomeKeepsLook, Looks, join_names, resource_evidence};
use crate::settings::{World, finding, note, origin_evidence};

/// Where session files live.
const SESSION_DIRS: [&str; 2] = ["/usr/share/xsessions", "/usr/share/wayland-sessions"];

/// A GNOME session other than Regolith's.
struct GnomeSession {
    /// Its `Name`, or the file name without `.desktop`.
    name: String,
    /// Its desktop list.
    desktops: Vec<String>,
}

/// The desktop list of a session file: `DesktopNames` split on `;`, each
/// entry split on `:` (as the display manager joins the entries into
/// `XDG_CURRENT_DESKTOP` and GLib splits that), empty names left out.
fn desktop_list(value: &str) -> Vec<String> {
    value
        .split(';')
        .flat_map(|entry| entry.split(':'))
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .collect()
}

/// The GNOME sessions: session files whose desktop list holds `GNOME` and
/// whose first desktop does not start with `Regolith`, in directory and
/// name order.
fn gnome_sessions(fs: &RootFs) -> Result<Vec<GnomeSession>, CheckError> {
    let mut sessions = Vec::new();
    for dir in SESSION_DIRS {
        for file in fs.read_dir(dir)? {
            let Some(stem) = file.strip_suffix(".desktop") else {
                continue;
            };
            let path = format!("{dir}/{file}");
            if fs.kind(&path)? != FileKind::File {
                continue;
            }
            let Some(groups) = fs
                .read_to_string(&path)?
                .as_deref()
                .and_then(keyfile::parse)
            else {
                continue;
            };
            let Some(entry) = groups.get("Desktop Entry") else {
                continue;
            };
            let desktops = entry
                .get("DesktopNames")
                .map(|e| desktop_list(&e.value))
                .unwrap_or_default();
            let gnome = desktops.iter().any(|d| d == "GNOME")
                && desktops.first().is_some_and(|d| !d.starts_with("Regolith"));
            if gnome {
                sessions.push(GnomeSession {
                    name: entry
                        .get("Name")
                        .map_or_else(|| stem.to_owned(), |e| e.value.clone()),
                    desktops,
                });
            }
        }
    }
    Ok(sessions)
}

/// Whether two values of a key are the same, picture equality for the
/// picture URIs.
fn equal(key: &str, a: &Value, b: &Value) -> bool {
    if key.starts_with("picture-uri") {
        doctor_core::look::same_picture(a, b)
    } else {
        a.same(b)
    }
}

/// One GNOME session's result for a key.
struct Kept<'p> {
    session: String,
    value: Value,
    user_db: String,
    write: &'p Write,
    own: doctor_core::gsettings::Resolved,
}

pub(super) fn evaluate(looks: &mut Looks<'_>) -> Result<Vec<Proposal>, CheckError> {
    if looks.predictions.is_empty() {
        return Ok(Vec::new());
    }
    let world = &looks.world;
    let sessions = gnome_sessions(&world.cx.fs)?;
    let keys = INTERFACE_STEPS
        .iter()
        .map(|(_, key)| (INTERFACE, *key))
        .chain(BACKGROUND_KEYS.iter().map(|key| (BACKGROUND, *key)));
    let mut proposals = Vec::new();
    for (schema_id, key_name) in keys {
        let Some((schema, key)) = world.key(schema_id, key_name) else {
            continue;
        };
        let path = schema.path.as_deref().unwrap_or("/");
        let mut kept: Vec<Kept<'_>> = Vec::new();
        for gnome in &sessions {
            let resolved = world.settings.resolve(schema, path, key, &gnome.desktops);
            if !World::from_user(&resolved) {
                continue;
            }
            let Some(write) = looks.predictions.iter().find_map(|p| {
                p.get(schema_id, key_name)
                    .filter(|w| equal(key_name, &w.value, &resolved.value))
            }) else {
                continue;
            };
            let own = world.settings.resolve_with(
                schema,
                path,
                key,
                &gnome.desktops,
                Layers {
                    user: false,
                    ..Layers::default()
                },
            );
            if equal(key_name, &own.value, &resolved.value) {
                continue;
            }
            kept.push(Kept {
                session: gnome.name.clone(),
                user_db: resolved.origin.path().to_owned(),
                value: resolved.value,
                write,
                own,
            });
        }
        // GNOME session files with the same result share one finding.
        let mut groups: Vec<(Vec<String>, &Kept<'_>)> = Vec::new();
        for k in &kept {
            let same = groups.iter_mut().find(|(_, g)| {
                g.value.same(&k.value)
                    && g.write.source == k.write.source
                    && g.own.value.same(&k.own.value)
                    && g.own.origin == k.own.origin
            });
            match same {
                Some((names, _)) => names.push(k.session.clone()),
                None => groups.push((vec![k.session.clone()], k)),
            }
        }
        for (names, k) in groups {
            let message = format!(
                "{schema_id} {key_name} is {} in the user's settings, as Regolith's look writes it, so the GNOME {} {} {} it instead of GNOME's own {}",
                k.value.print(),
                if names.len() == 1 {
                    "session"
                } else {
                    "sessions"
                },
                join_names(&names),
                if names.len() == 1 { "shows" } else { "show" },
                k.own.value.print()
            );
            let evidence = vec![
                Evidence::file(&k.user_db).with_note(note(schema_id, key_name, &k.value)),
                resource_evidence(&k.write.source),
                origin_evidence(&k.own.origin, note(schema_id, key_name, &k.own.value)),
            ];
            let fix = format!(
                "The GNOME and Regolith sessions share one settings database, so this is not something to repair in place: `gsettings reset {schema_id} {key_name}` gives every session GNOME's {}, the Regolith sessions too, until the next look refresh writes the look's value again.",
                k.own.value.print()
            );
            proposals.push(Proposal::manual(finding(
                GnomeKeepsLook::ID,
                Severity::Info,
                FixClass::ReportOnly,
                &[Session::Gnome],
                message,
                evidence,
                fix,
            )));
        }
    }
    Ok(proposals)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_lists_split_on_both_separators() {
        assert_eq!(desktop_list("ubuntu;GNOME"), ["ubuntu", "GNOME"]);
        assert_eq!(desktop_list("pop:GNOME"), ["pop", "GNOME"]);
        assert_eq!(desktop_list("a::b;;c;"), ["a", "b", "c"]);
    }
}
