//! KBD-001: a GNOME or XKB shortcut on one of Regolith's keys, or on the
//! combination of a window manager binding ([`super::grabs`]).
//!
//! Regolith's keys are the accelerators Regolith-owned override files take
//! away from GNOME: for each shortcut key and each session, those of the
//! value the key would have with the Regolith-owned desktop sections of
//! that session's desktops left out, but not of the value with them in.

use std::collections::BTreeSet;

use doctor_core::accel::Accel;
use doctor_core::fix::Proposal;
use doctor_core::gsettings::{Key, OverrideValue, Resolved, Schema, SessionInfo};
use doctor_core::gvariant::Value;
use doctor_core::{CheckError, FixClass, Session, Severity};

use super::{
    CUSTOM_KEYBINDING, INPUT_SOURCES, MEDIA_KEYS, Packages, Setting, Shortcuts, WM_KEYBINDINGS,
    World, command_repair, finding, fix_summary, origin_evidence, session_name, set_command,
    undo_command,
};

/// The accelerators of a shortcut value: each parsable entry of a list of
/// strings, or a single string. For `xkb-options`, the group-switch
/// options.
pub(crate) fn accels(value: &Value, xkb: bool) -> Vec<(usize, Accel)> {
    let parse = |s: &str| {
        if xkb {
            Accel::of_xkb_option(s)
        } else {
            Accel::parse(s)
        }
    };
    // The keys are of type `s` or `as`: a list, or one string.
    match value {
        Value::Array(_, items) => items
            .iter()
            .enumerate()
            .filter_map(|(i, item)| Some((i, parse(item.as_str()?)?)))
            .collect(),
        single => single
            .as_str()
            .and_then(parse)
            .map(|a| vec![(0, a)])
            .unwrap_or_default(),
    }
}

/// The shortcut keys: every string or list-of-strings key of the two
/// shortcut schemas, and `xkb-options`.
fn shortcut_keys<'w>(world: &'w World<'_>) -> Vec<(&'w Schema, &'w Key, bool)> {
    let mut keys = Vec::new();
    for id in [MEDIA_KEYS, WM_KEYBINDINGS] {
        let Some(schema) = world.settings.schema(id).filter(|s| s.path.is_some()) else {
            continue;
        };
        for key in schema.keys.values() {
            if matches!(key.ty.as_str(), "s" | "as") && key.name != "custom-keybindings" {
                keys.push((schema, key, false));
            }
        }
    }
    if let Some((schema, key)) = world.key(INPUT_SOURCES, "xkb-options") {
        if key.ty.as_str() == "as" {
            keys.push((schema, key, true));
        }
    }
    keys
}

/// One collision: a session, a setting (key or custom-keybinding path),
/// an accelerator.
struct Collision<'w> {
    session: Session,
    schema: &'w Schema,
    path: String,
    key: &'w Key,
    xkb: bool,
    accel: Accel,
    resolved: Resolved,
    label: String,
}

pub(super) fn evaluate(world: &mut World<'_>) -> Result<Vec<Proposal>, CheckError> {
    if world.installed().next().is_none() {
        return Ok(Vec::new());
    }
    let packages = world.packages()?.clone();
    let world = &*world;
    let mut proposals = regolith_collisions(world, &packages);
    // The second half: collisions with the bindings, each session, setting
    // and accelerator once, none the first half already reports.
    let known: Vec<super::grabs::Known> =
        proposals.iter().map(|(known, _)| known.clone()).collect();
    let mut out: Vec<Proposal> = proposals.drain(..).map(|(_, p)| p).collect();
    out.extend(super::grabs::evaluate(world, &packages, &known)?);
    Ok(out)
}

/// The first half: GNOME and XKB shortcuts on Regolith's keys, each with
/// what it is about.
fn regolith_collisions(
    world: &World<'_>,
    packages: &Packages,
) -> Vec<(super::grabs::Known, Proposal)> {
    let keys = shortcut_keys(world);
    if keys.is_empty() {
        return Vec::new();
    }
    let regolith = regolith_keys(world, &keys, packages);
    if regolith.is_empty() {
        return Vec::new();
    }
    let mut collisions = Vec::new();
    for session in world.installed() {
        for &(schema, key, xkb) in &keys {
            if !Setting::of(&schema.id, &key.name).consumed(session, packages) {
                continue;
            }
            let resolved = world.resolve(schema, key, session);
            let label = format!("{} {}", schema.id, key.name);
            let path = schema.path.clone().unwrap_or_default();
            collect(
                &mut collisions,
                session,
                schema,
                path,
                key,
                xkb,
                resolved,
                label,
                &regolith,
            );
        }
        if Setting::MediaKeys.consumed(session, packages) {
            custom_collisions(world, session, &regolith, &mut collisions);
        }
    }
    let mut proposals = Vec::new();
    for c in &collisions {
        let other = collisions.iter().find(|o| {
            o.session != c.session
                && o.schema.id == c.schema.id
                && o.path == c.path
                && o.key.name == c.key.name
                && o.accel == c.accel
        });
        let other_name = session_name(match c.session {
            Session::I3 => Session::Sway,
            _ => Session::I3,
        });
        let other_installed = world.installed().any(|s| s.session != c.session);
        let tail = match (other, other_installed) {
            (Some(_), _) => format!("the {other_name} session has the same collision"),
            (None, true) => format!("the {other_name} session does not"),
            (None, false) => format!("the {other_name} session is not installed"),
        };
        let what = if c.xkb {
            "the XKB option".to_owned()
        } else {
            "the shortcut".to_owned()
        };
        let message = format!(
            "{} takes {}, one of Regolith's keys, through {what}; {tail}",
            c.label,
            c.accel.label()
        );
        let remaining = without(&c.resolved.value, &regolith, c.xkb);
        let repair = command_repair(
            &c.resolved,
            world,
            set_command(c.schema, &c.path, &c.key.name, &remaining),
            undo_command(world, c.schema, &c.path, c.key),
        );
        let evidence = vec![origin_evidence(
            &c.resolved.origin,
            format!("{} = {}", c.label, c.resolved.value.print()),
        )];
        let fix = fix_summary(&repair, "Remove the accelerator from the GNOME setting.");
        let known = (
            c.session,
            c.schema.id.clone(),
            c.path.clone(),
            c.key.name.clone(),
            c.accel,
        );
        proposals.push((
            known,
            Proposal {
                finding: finding(
                    Shortcuts::ID,
                    Severity::Warning,
                    FixClass::Guided,
                    &[c.session],
                    message,
                    evidence,
                    fix,
                ),
                repair,
            },
        ));
    }
    proposals
}

#[allow(clippy::too_many_arguments)]
fn collect<'w>(
    collisions: &mut Vec<Collision<'w>>,
    session: &SessionInfo,
    schema: &'w Schema,
    path: String,
    key: &'w Key,
    xkb: bool,
    resolved: Resolved,
    label: String,
    regolith: &BTreeSet<Accel>,
) {
    let mut seen = BTreeSet::new();
    for (_, accel) in accels(&resolved.value, xkb) {
        if regolith.contains(&accel) && seen.insert(accel) {
            collisions.push(Collision {
                session: session.session,
                schema,
                path: path.clone(),
                key,
                xkb,
                accel,
                resolved: resolved.clone(),
                label: label.clone(),
            });
        }
    }
}

/// Collisions of the custom keybindings the effective
/// `custom-keybindings` list names, each read at its own path.
fn custom_collisions<'w>(
    world: &'w World<'_>,
    session: &SessionInfo,
    regolith: &BTreeSet<Accel>,
    collisions: &mut Vec<Collision<'w>>,
) {
    let (Some((media, list_key)), Some(custom)) = (
        world.key(MEDIA_KEYS, "custom-keybindings"),
        world
            .settings
            .schema(CUSTOM_KEYBINDING)
            .filter(|s| s.path.is_none()),
    ) else {
        return;
    };
    let Some(binding) = custom.keys.get("binding").filter(|k| k.ty.as_str() == "s") else {
        return;
    };
    let list = world.resolve(media, list_key, session);
    let paths: Vec<String> = list
        .value
        .as_strs()
        .unwrap_or_default()
        .into_iter()
        .filter(|p| doctor_core::gsettings::is_valid_path(p))
        .map(str::to_owned)
        .collect();
    for path in paths {
        let resolved = world
            .settings
            .resolve(custom, &path, binding, &session.desktops);
        let label = format!("{CUSTOM_KEYBINDING}:{path} binding");
        collect(
            collisions,
            session,
            custom,
            path.clone(),
            binding,
            false,
            resolved,
            label,
            regolith,
        );
    }
}

/// Regolith's keys, from both sessions.
fn regolith_keys(
    world: &World<'_>,
    keys: &[(&Schema, &Key, bool)],
    packages: &Packages,
) -> BTreeSet<Accel> {
    let mut out = BTreeSet::new();
    for session in &world.sessions {
        let owned_here = |o: &OverrideValue| {
            packages.regolith_files.contains(&o.file)
                && o.desktop
                    .as_ref()
                    .is_some_and(|d| session.desktops.contains(d))
        };
        for &(schema, key, xkb) in keys {
            let (with, _) = world
                .settings
                .default_value(schema, key, &session.desktops, &|_| true);
            let (without, _) = world
                .settings
                .default_value(schema, key, &session.desktops, &|o| !owned_here(o));
            let kept: BTreeSet<Accel> = accels(&with, xkb).into_iter().map(|(_, a)| a).collect();
            out.extend(
                accels(&without, xkb)
                    .into_iter()
                    .map(|(_, a)| a)
                    .filter(|a| !kept.contains(a)),
            );
        }
    }
    out
}

/// The value without the entries that are Regolith's keys; a single
/// binding becomes empty.
fn without(value: &Value, regolith: &BTreeSet<Accel>, xkb: bool) -> Value {
    let colliding: BTreeSet<usize> = accels(value, xkb)
        .into_iter()
        .filter(|(_, a)| regolith.contains(a))
        .map(|(i, _)| i)
        .collect();
    match value {
        Value::Array(ty, items) => Value::Array(
            ty.clone(),
            items
                .iter()
                .enumerate()
                .filter(|(i, _)| !colliding.contains(i))
                .map(|(_, v)| v.clone())
                .collect(),
        ),
        // A string becomes empty; the keys hold no other type.
        single => single
            .as_str()
            .map_or(single.clone(), |_| Value::String(String::new())),
    }
}
