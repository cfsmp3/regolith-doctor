//! SES-007: Regolith's session defaults lost to user values.

use doctor_core::fix::Proposal;
use doctor_core::{CheckError, Evidence, FixClass, Severity};

use super::{
    CUSTOM_KEYBINDING, INPUT_SOURCES, INTERFACE, LostDefaults, MEDIA_KEYS, Setting, WM_KEYBINDINGS,
    World, command_repair, finding, fix_summary, merge, note, reset_command, undo_command,
};

/// Keys the look loader writes; the look checks are about them.
const LOOK_KEYS: &[(&str, &str)] = &[
    (INTERFACE, "gtk-theme"),
    (INTERFACE, "icon-theme"),
    (INTERFACE, "font-name"),
    (INTERFACE, "document-font-name"),
    (INTERFACE, "monospace-font-name"),
    (INTERFACE, "color-scheme"),
    ("org.gnome.desktop.background", "picture-uri"),
    ("org.gnome.desktop.background", "picture-uri-dark"),
    ("org.gnome.desktop.background", "picture-options"),
    ("org.gnome.desktop.background", "primary-color"),
    ("org.gnome.desktop.background", "secondary-color"),
    ("org.gnome.desktop.background", "color-shading-type"),
    ("org.gnome.desktop.screensaver", "picture-uri"),
    ("org.gnome.desktop.screensaver", "picture-options"),
    ("org.gnome.desktop.screensaver", "primary-color"),
    ("org.gnome.desktop.screensaver", "secondary-color"),
    ("org.gnome.desktop.screensaver", "color-shading-type"),
];

/// Whether the shortcut check covers a key.
fn is_shortcut(schema: &str, key: &str) -> bool {
    matches!(schema, MEDIA_KEYS | CUSTOM_KEYBINDING | WM_KEYBINDINGS)
        || (schema == INPUT_SOURCES && key == "xkb-options")
}

pub(super) fn evaluate(world: &mut World<'_>) -> Result<Vec<Proposal>, CheckError> {
    let Some(user_db) = world.user_db().map(str::to_owned) else {
        return Ok(Vec::new());
    };
    // Candidate keys first, so the installed set is read only when needed.
    let candidates: Vec<_> = world
        .settings
        .overrides
        .iter()
        .filter(|o| o.desktop.is_some())
        .filter(|o| {
            !is_shortcut(&o.schema, &o.key)
                && !LOOK_KEYS.contains(&(o.schema.as_str(), o.key.as_str()))
        })
        .filter(|o| {
            world
                .key(&o.schema, &o.key)
                .is_some_and(|(s, _)| s.dir == o.dir)
        })
        .cloned()
        .collect();
    if candidates.is_empty() {
        return Ok(Vec::new());
    }
    let packages = world.packages()?.clone();
    let mut proposals = Vec::new();
    for session in world.installed() {
        let first = &session.desktops[0];
        // The Regolith value of each key: the last Regolith-owned value in
        // the section of the session's first desktop.
        let mut regolith: Vec<&doctor_core::gsettings::OverrideValue> = Vec::new();
        for o in candidates.iter().filter(|o| {
            o.desktop.as_deref() == Some(first.as_str())
                && packages.regolith_files.contains(&o.file)
        }) {
            regolith.retain(|r| !(r.schema == o.schema && r.key == o.key));
            regolith.push(o);
        }
        for o in regolith {
            let (schema, key) = world.key(&o.schema, &o.key).expect("a candidate");
            if !Setting::of(&o.schema, &o.key).consumed(session, &packages) {
                continue;
            }
            let resolved = world.resolve(schema, key, session);
            if !World::from_user(&resolved) || resolved.value.same(&o.value) {
                continue;
            }
            let path = schema.path.as_deref().unwrap_or("/");
            let repair = command_repair(
                &resolved,
                world,
                reset_command(schema, path, &key.name),
                undo_command(world, schema, path, key),
            );
            let message = format!(
                "{} {} is {} in the user's settings, not Regolith's {} for this session",
                o.schema,
                o.key,
                resolved.value.print(),
                o.value.print()
            );
            let evidence = vec![
                Evidence::file(&user_db).with_note(note(&o.schema, &o.key, &resolved.value)),
                Evidence::file(&o.file)
                    .at_line(o.line)
                    .with_note(note(&o.schema, &o.key, &o.value)),
            ];
            let fix = fix_summary(&repair, "Reset the key to Regolith's value.");
            proposals.push(Proposal {
                finding: finding(
                    LostDefaults::ID,
                    Severity::Warning,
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
