//! KBD-001, second half: a GNOME shortcut or a layout-switch option on the
//! combination of a binding of the window manager configuration, where the
//! user (or the administrator) made one of the two sides.
//!
//! # Who takes a GNOME shortcut, per session
//!
//! - **i3**: gnome-settings-daemon's media-keys plugin, when the session
//!   requires `org.gnome.SettingsDaemon.MediaKeys`: every string or list of
//!   strings key of the media-keys schema (the `*-static` ones included)
//!   and the `binding` of each custom keybinding the effective
//!   `custom-keybindings` list names. gnome-flashback, when the session
//!   requires it and its `input-sources` setting is true: the window
//!   manager keybindings `switch-input-source` and
//!   `switch-input-source-backward`.
//! - **sway**: regolith-inputd from 0.6.0 (in dpkg's version order), which
//!   mirrors into sway the custom keybindings with both a `binding` and a
//!   `command`, and the [`MIRRORED`] media keys, nine of them `--locked`.
//!
//! # A collision
//!
//! An accelerator a reader takes and a binding of the default mode with no
//! device restriction (and, on sway, no `--to-code`) on the same keysym
//! with the same modifiers. The binding's modifiers map as `Mod4` Super,
//! `Mod1` Alt, `Control` Control, `Shift` Shift and `Mod3` Hyper; any other
//! modifier never matches. A key of one character folds to lower case. On
//! i3 the accelerator is read with GTK's grammar ([`Accel::parse`]) and
//! the binding's flags do not matter. On sway it is read as regolith-inputd
//! reads it (`<Primary>` and `<Control>` Control, `<Alt>` and `<Meta>`
//! Mod1, `<Super>` Mod4, `<Hyper>` Mod3, `<Shift>`, `<Release>` a flag), and
//! the binding's conflict flags must equal those of the mirrored binding:
//! `--release` from `<Release>`, `--locked` from the key.
//!
//! The user made the GNOME side when the effective value comes from a
//! dconf database; the binding side when its file lies in the home, or a
//! key or modifier of its combo comes from a user `set` line or a user
//! resource ([`WmConfig::provenance`]).
//!
//! # Layout-switch options
//!
//! `grp:win_space_toggle`, `grp:alt_space_toggle` and
//! `grp:ctrl_space_toggle`, from the options the keymap gets: on i3 GNOME's
//! `xkb-options` when the GNOME list is in force, else localed's options
//! when its file sets a layout (`XKBOPTIONS` of `/etc/default/keyboard` on
//! dpkg systems; on rpm systems `XKBOPTIONS` of `/etc/vconsole.conf` when
//! it assigns any `XKB*` key, else the `Option "XkbOptions"` line of
//! `/etc/X11/xorg.conf.d/00-keyboard.conf`, the keyboard model's
//! [`keyboard::localed_settings`]); on sway GNOME's `xkb-options` when regolith-inputd is
//! installed and they are not empty, else the last `input type:keyboard`
//! (or else `input *`) `xkb_options` line, else `XKB_DEFAULT_OPTIONS`.
//! Options from files count whoever made the bindings; GNOME's follow the
//! shortcuts' rule.

use std::collections::{BTreeMap, BTreeSet};

use doctor_core::accel::{Accel, modifier as accel_bits};
use doctor_core::fix::{Proposal, Repair};
use doctor_core::gsettings::{Key, Origin, Resolved, Schema, SessionInfo};
use doctor_core::gvariant::Value;
use doctor_core::resources;
use doctor_core::version::Version;
use doctor_core::xres::session::{self as xsession, HomeFiles};
use doctor_core::{CheckError, Evidence, FixClass, Session, Severity};

use super::{
    CUSTOM_KEYBINDING, FLASHBACK, INPUT_SOURCES, MEDIA_KEYS, Packages, Setting, Shortcuts,
    WM_KEYBINDINGS, World, command_repair, finding, fix_summary, origin_evidence, set_command,
    undo_command,
};
use crate::desktop::Desktop;
use crate::keyboard::{self, binding_evidence};
use crate::wm_view::{Binding, Provenance, modifier};

/// The media keys regolith-inputd 0.6.1 mirrors into sway, each with
/// whether it is bound `--locked`.
pub(crate) const MIRRORED: [(&str, bool); 21] = [
    ("terminal", false),
    ("home", false),
    ("www", false),
    ("calculator", false),
    ("control-center", false),
    ("screensaver", false),
    ("logout", false),
    ("reboot", false),
    ("shutdown", false),
    ("volume-mute", true),
    ("volume-down", true),
    ("volume-up", true),
    ("mic-mute", true),
    ("play", true),
    ("pause", true),
    ("stop", true),
    ("previous", true),
    ("next", true),
    ("media", false),
    ("help", false),
    ("email", false),
];

/// The first regolith-inputd release that mirrors shortcuts into sway.
const INPUTD_SHORTCUTS: &str = "0.6.0";

/// A finding the first half of KBD-001 already makes: session, schema,
/// path, key and accelerator.
pub(super) type Known = (Session, String, String, String, Accel);

/// An accelerator as a session's reader takes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Taken {
    accel: Accel,
    /// `<Release>` (sway only).
    release: bool,
}

impl Taken {
    fn label(&self) -> String {
        let release = if self.release { "<Release>" } else { "" };
        format!("{release}{}", self.accel.label())
    }
}

/// A GNOME setting a session's GNOME side grabs or mirrors.
struct Reader<'w> {
    schema: &'w Schema,
    path: String,
    key: &'w Key,
    label: String,
    resolved: Resolved,
    /// On sway, whether regolith-inputd binds it `--locked`; `None` on i3.
    mirrored: Option<bool>,
}

/// A default-mode binding a collision can involve.
struct Candidate<'c> {
    binding: &'c Binding,
    accel: Accel,
    provenance: Provenance,
}

/// regolith-inputd's reading of an accelerator (`parse_accelerator` at
/// v0.6.1): no blank anywhere, modifier names in any letter case, and a
/// key with no `<`, `>` or `+`. The key is compared as GTK compares it.
fn inputd_accel(text: &str) -> Option<Taken> {
    if text.chars().any(char::is_whitespace) {
        return None;
    }
    let mut rest = text;
    let mut mods = 0;
    let mut release = false;
    while let Some(tail) = rest.strip_prefix('<') {
        let (name, tail) = tail.split_once('>')?;
        match name.to_ascii_lowercase().as_str() {
            "release" => release = true,
            "primary" | "control" => mods |= accel_bits::CONTROL,
            "shift" => mods |= accel_bits::SHIFT,
            "alt" | "meta" => mods |= accel_bits::ALT,
            "super" => mods |= accel_bits::SUPER,
            "hyper" => mods |= accel_bits::HYPER,
            _ => return None,
        }
        rest = tail;
    }
    if rest.is_empty() || rest.contains(['<', '>', '+']) {
        return None;
    }
    let keysym = Accel::parse(rest)?.keysym;
    Some(Taken {
        accel: Accel { keysym, mods },
        release,
    })
}

/// The accelerator of a session's reader for one entry.
fn taken(entry: &str, sway: bool) -> Option<Taken> {
    if sway {
        inputd_accel(entry)
    } else {
        Accel::parse(entry).map(|accel| Taken {
            accel,
            release: false,
        })
    }
}

/// The entries of a value that holds one string or a list of strings.
fn entries(value: &Value) -> Vec<(usize, &str)> {
    match value {
        Value::Array(_, items) => items
            .iter()
            .enumerate()
            .filter_map(|(i, item)| Some((i, item.as_str()?)))
            .collect(),
        single => single.as_str().map(|s| vec![(0, s)]).unwrap_or_default(),
    }
}

/// The value without the entries at `drop`: a list keeps the others in
/// their order and spelling, a single string becomes empty.
fn without(value: &Value, drop: &BTreeSet<usize>) -> Value {
    match value {
        Value::Array(ty, items) => Value::Array(
            ty.clone(),
            items
                .iter()
                .enumerate()
                .filter(|(i, _)| !drop.contains(i))
                .map(|(_, v)| v.clone())
                .collect(),
        ),
        single => single
            .as_str()
            .map_or(single.clone(), |_| Value::String(String::new())),
    }
}

/// A binding's combo as an accelerator: `None` when a modifier has no
/// GNOME counterpart or the keysym is unknown.
pub(crate) fn binding_accel(binding: &Binding) -> Option<Accel> {
    let keysym = binding.keysym?;
    if binding.mods & (modifier::MOD2 | modifier::MOD5 | modifier::LOCK) != 0 {
        return None;
    }
    let mut mods = 0;
    for (bit, accel) in [
        (modifier::SHIFT, accel_bits::SHIFT),
        (modifier::CONTROL, accel_bits::CONTROL),
        (modifier::MOD1, accel_bits::ALT),
        (modifier::MOD3, accel_bits::HYPER),
        (modifier::MOD4, accel_bits::SUPER),
    ] {
        if binding.mods & bit != 0 {
            mods |= accel;
        }
    }
    // A key of one character folds to lower case, as in an accelerator.
    let key = binding.combo.rsplit('+').next().unwrap_or_default();
    let keysym = if key.chars().count() == 1 {
        Accel::parse(key).map_or(keysym, |a| a.keysym)
    } else {
        keysym
    };
    Some(Accel { keysym, mods })
}

/// Whether the effective value comes from a dconf database: the user's,
/// or another database of the profile (the administrator's).
fn from_database(origin: &Origin) -> bool {
    matches!(origin, Origin::User { .. } | Origin::Database { .. })
}

/// Whether the installed regolith-inputd mirrors shortcuts.
fn inputd_mirrors(packages: &Packages) -> bool {
    mirrors_shortcuts(packages.inputd_version.as_ref())
}

pub(crate) fn mirrors_shortcuts(version: Option<&Version>) -> bool {
    let floor = Version::parse(INPUTD_SHORTCUTS).expect("a valid version");
    version.is_some_and(|v| *v >= floor)
}

/// The settings a session's GNOME side grabs (i3) or mirrors (sway).
fn readers<'w>(
    world: &'w World<'_>,
    session: &SessionInfo,
    packages: &Packages,
) -> Vec<Reader<'w>> {
    let mut out = Vec::new();
    let sway = session.session == Session::Sway;
    let reader = |schema: &'w Schema, key: &'w Key, mirrored: Option<bool>| Reader {
        schema,
        path: schema.path.clone().unwrap_or_default(),
        key,
        label: format!("{} {}", schema.id, key.name),
        resolved: world.resolve(schema, key, session),
        mirrored,
    };
    let text_key = |k: &Key| matches!(k.ty.as_str(), "s" | "as");
    if sway {
        if !inputd_mirrors(packages) {
            return out;
        }
        if let Some(schema) = world
            .settings
            .schema(MEDIA_KEYS)
            .filter(|s| s.path.is_some())
        {
            for (name, locked) in MIRRORED {
                if let Some(key) = schema.keys.get(name).filter(|k| text_key(k)) {
                    out.push(reader(schema, key, Some(locked)));
                }
            }
        }
        out.extend(custom_readers(world, session, true));
        return out;
    }
    if Setting::MediaKeys.consumed(session, packages) {
        if let Some(schema) = world
            .settings
            .schema(MEDIA_KEYS)
            .filter(|s| s.path.is_some())
        {
            for key in schema.keys.values() {
                if text_key(key) && key.name != "custom-keybindings" {
                    out.push(reader(schema, key, None));
                }
            }
        }
        out.extend(custom_readers(world, session, false));
    }
    let flashback_sources = world
        .key(FLASHBACK, "input-sources")
        .is_some_and(|(schema, key)| {
            world.resolve(schema, key, session).value == Value::Bool(true)
        });
    if session.requires("gnome-flashback") && flashback_sources {
        for name in ["switch-input-source", "switch-input-source-backward"] {
            if let Some((schema, key)) =
                world.key(WM_KEYBINDINGS, name).filter(|(_, k)| text_key(k))
            {
                out.push(reader(schema, key, None));
            }
        }
    }
    out
}

/// Media-key settings with an effective accelerator, by session.
pub(crate) fn media_bindings(world: &World<'_>) -> Result<[BTreeSet<String>; 2], CheckError> {
    let packages = Packages::load(world.cx)?;
    let mut result = [BTreeSet::new(), BTreeSet::new()];
    for session in world.installed() {
        let sway = session.session == Session::Sway;
        for reader in readers(world, session, &packages) {
            if reader.schema.id == MEDIA_KEYS
                && entries(&reader.resolved.value)
                    .iter()
                    .any(|(_, text)| taken(text, sway).is_some())
            {
                result[usize::from(sway)].insert(reader.key.name.clone());
            }
        }
    }
    Ok(result)
}

/// The custom keybindings the effective `custom-keybindings` list names,
/// each read at its own path; for sway only those whose `binding` and
/// `command` are both set, as regolith-inputd mirrors them.
fn custom_readers<'w>(world: &'w World<'_>, session: &SessionInfo, sway: bool) -> Vec<Reader<'w>> {
    let (Some((media, list_key)), Some(custom)) = (
        world.key(MEDIA_KEYS, "custom-keybindings"),
        world
            .settings
            .schema(CUSTOM_KEYBINDING)
            .filter(|s| s.path.is_none()),
    ) else {
        return Vec::new();
    };
    let Some(binding) = custom.keys.get("binding").filter(|k| k.ty.as_str() == "s") else {
        return Vec::new();
    };
    let list = world.resolve(media, list_key, session);
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for path in list.value.as_strs().unwrap_or_default() {
        if !doctor_core::gsettings::is_valid_path(path) || !seen.insert(path) {
            continue;
        }
        let resolved = world
            .settings
            .resolve(custom, path, binding, &session.desktops);
        if sway {
            let command = custom.keys.get("command").map(|command| {
                world
                    .settings
                    .resolve(custom, path, command, &session.desktops)
                    .value
            });
            let set = |v: Option<&Value>| v.and_then(Value::as_str).is_some_and(|s| !s.is_empty());
            if !set(Some(&resolved.value)) || !set(command.as_ref()) {
                continue;
            }
        }
        out.push(Reader {
            schema: custom,
            path: path.to_owned(),
            key: binding,
            label: format!("{CUSTOM_KEYBINDING}:{path} binding"),
            resolved,
            mirrored: sway.then_some(false),
        });
    }
    out
}

/// Evidence for a binding and, after it, each user resource its key comes
/// from.
fn candidate_evidence(candidate: &Candidate<'_>) -> Vec<Evidence> {
    let mut out = vec![binding_evidence(candidate.binding)];
    for r in &candidate.provenance.key_resources {
        out.push(
            Evidence::file(&r.path)
                .at_line(r.line)
                .with_note(format!("{}: {}", r.key, r.value)),
        );
    }
    out
}

/// `the binding A` or `the bindings A and B`.
fn bindings_phrase(hits: &[&Candidate<'_>]) -> String {
    let mut combos: Vec<&str> = Vec::new();
    for hit in hits {
        if !combos.contains(&hit.binding.combo.as_str()) {
            combos.push(&hit.binding.combo);
        }
    }
    match combos.as_slice() {
        [one] => format!("the binding {one}"),
        [rest @ .., last] => format!("the bindings {} and {last}", rest.join(", ")),
        [] => String::new(),
    }
}

/// The sway advice that goes with clearing a mirrored shortcut.
const RELOAD: &str = "after clearing the shortcut, reload sway (swaymsg reload): regolith-inputd unbinds the combination, which stays unbound until sway reads its configuration again";

/// The collisions of every installed session that the first half of
/// KBD-001 does not already report.
pub(super) fn evaluate(
    world: &World<'_>,
    packages: &Packages,
    known: &[Known],
) -> Result<Vec<Proposal>, CheckError> {
    let mut desktop = Desktop::load(world.cx)?;
    let home = world.home.as_deref().map(HomeFiles::new);
    let mut out = Vec::new();
    let sessions: Vec<&SessionInfo> = world.installed().collect();
    for session in sessions {
        let config = desktop.wm(session.session)?.clone();
        let sway = session.session == Session::Sway;
        let resources = xsession::resolve(&world.cx.fs, home.as_ref(), session.session);
        let candidates: Vec<Candidate<'_>> = config
            .bindings
            .iter()
            .filter(|b| b.mode.is_none() && b.keycode.is_none() && !(sway && b.to_code))
            .filter_map(|binding| {
                Some(Candidate {
                    binding,
                    accel: binding_accel(binding)?,
                    provenance: config.provenance(binding, &resources, home.as_ref()),
                })
            })
            .collect();
        if candidates.is_empty() {
            continue;
        }
        let is_known = |schema: &str, path: &str, key: &str, accels: &[Accel]| {
            known.iter().any(|(s, sc, p, k, a)| {
                *s == session.session && sc == schema && p == path && k == key && accels.contains(a)
            })
        };
        for reader in readers(world, session, packages) {
            // The entries of each accelerator, in the order first met.
            let mut groups: Vec<(Taken, BTreeSet<usize>)> = Vec::new();
            for (index, entry) in entries(&reader.resolved.value) {
                let Some(t) = taken(entry, sway) else {
                    continue;
                };
                match groups.iter_mut().find(|(g, _)| *g == t) {
                    Some((_, set)) => {
                        set.insert(index);
                    }
                    None => groups.push((t, BTreeSet::from([index]))),
                }
            }
            for (t, indices) in groups {
                let hits: Vec<&Candidate<'_>> = candidates
                    .iter()
                    .filter(|c| c.accel == t.accel)
                    .filter(|c| match reader.mirrored {
                        Some(locked) => {
                            let mut want = BTreeSet::new();
                            if t.release {
                                want.insert("--release");
                            }
                            if locked {
                                want.insert("--locked");
                            }
                            c.binding.conflict_flags() == want
                        }
                        None => true,
                    })
                    .collect();
                if hits.is_empty() {
                    continue;
                }
                if !from_database(&reader.resolved.origin)
                    && !hits.iter().any(|c| c.provenance.user)
                {
                    continue;
                }
                let parsed: Vec<Accel> = entries(&reader.resolved.value)
                    .into_iter()
                    .filter(|(i, _)| indices.contains(i))
                    .filter_map(|(_, e)| Accel::parse(e))
                    .chain([t.accel])
                    .collect();
                if is_known(&reader.schema.id, &reader.path, &reader.key.name, &parsed) {
                    continue;
                }
                out.push(shortcut_proposal(
                    world,
                    session.session,
                    &reader,
                    t,
                    &indices,
                    &hits,
                ));
            }
        }
        out.extend(option_proposals(
            world,
            &mut desktop,
            session,
            &candidates,
            &is_known,
        )?);
    }
    Ok(out)
}

fn shortcut_proposal(
    world: &World<'_>,
    session: Session,
    reader: &Reader<'_>,
    t: Taken,
    indices: &BTreeSet<usize>,
    hits: &[&Candidate<'_>],
) -> Proposal {
    let bindings = bindings_phrase(hits);
    let message = match reader.mirrored {
        None => format!(
            "{} takes {} in the i3 session, the combination of {bindings}: in X11 only the first program to grab a combination receives it, and which one grabs it first can change from one login to the next",
            reader.label,
            t.label()
        ),
        Some(_) => format!(
            "{} takes {}, which regolith-inputd mirrors into the sway session over {bindings}: sway keeps the newer of two bindings it takes for the same one, so the shortcut runs instead; {RELOAD}",
            reader.label,
            t.label()
        ),
    };
    let remaining = without(&reader.resolved.value, indices);
    let repair = command_repair(
        &reader.resolved,
        world,
        set_command(reader.schema, &reader.path, &reader.key.name, &remaining),
        undo_command(world, reader.schema, &reader.path, reader.key),
    );
    let mut evidence = vec![origin_evidence(
        &reader.resolved.origin,
        format!("{} = {}", reader.label, reader.resolved.value.print()),
    )];
    for hit in hits {
        evidence.extend(candidate_evidence(hit));
    }
    let mut fix = fix_summary(&repair, "Remove the accelerator from the GNOME setting.");
    if reader.mirrored.is_some() {
        fix.push_str(" Then reload sway (swaymsg reload): clearing a mirrored shortcut leaves its combination unbound until sway reads its configuration again.");
    }
    Proposal {
        finding: finding(
            Shortcuts::ID,
            Severity::Warning,
            FixClass::Guided,
            &[session],
            message,
            evidence,
            fix,
        ),
        repair,
    }
}

/// Where a session's keyboard options come from.
enum Options {
    /// GNOME's `xkb-options`.
    Gnome {
        schema_key: (&'static str, &'static str),
        resolved: Resolved,
    },
    /// A file: its line and what it sets.
    File {
        path: String,
        line: u32,
        note: String,
        what: String,
        value: String,
    },
}

/// The options the session's keymap gets, by source.
fn session_options(
    world: &World<'_>,
    desktop: &mut Desktop<'_>,
    session: &SessionInfo,
) -> Result<Vec<Options>, CheckError> {
    let gnome = || -> Option<Resolved> {
        let (schema, key) = world.key(INPUT_SOURCES, "xkb-options")?;
        (key.ty.as_str() == "as").then(|| world.resolve(schema, key, session))
    };
    let gnome_options = |resolved: Resolved| Options::Gnome {
        schema_key: (INPUT_SOURCES, "xkb-options"),
        resolved,
    };
    match session.session {
        Session::Sway => {
            if desktop.has_package("regolith-inputd")? {
                if let Some(resolved) =
                    gnome().filter(|r| r.value.as_strs().is_some_and(|l| !l.is_empty()))
                {
                    return Ok(vec![gnome_options(resolved)]);
                }
            }
            let config = desktop.wm(Session::Sway)?;
            if let Some(input) = keyboard::sway_own(config, "xkb_options") {
                return Ok(vec![Options::File {
                    path: input.place.path.clone(),
                    line: input.place.line,
                    note: format!("input {} xkb_options {}", input.identifier, input.value),
                    what: format!(
                        "the xkb_options of input {} at {}:{}",
                        input.identifier, input.place.path, input.place.line
                    ),
                    value: input.value.clone(),
                }]);
            }
            let env = resources::xkb_environment(&world.cx.fs, world.home.as_deref())?;
            Ok(env
                .get("XKB_DEFAULT_OPTIONS")
                .map(|a| Options::File {
                    path: a.path.clone(),
                    line: a.line,
                    note: format!("XKB_DEFAULT_OPTIONS={}", a.value),
                    what: format!("XKB_DEFAULT_OPTIONS in {}", a.path),
                    value: a.value.clone(),
                })
                .into_iter()
                .collect())
        }
        _ => {
            if keyboard::gnome_in_force(desktop, Session::I3)? {
                return Ok(gnome().map(gnome_options).into_iter().collect());
            }
            x11_options(world)
        }
    }
}

/// The i3 options without the GNOME list, by the place that set them:
/// localed's file for those of its options the keymap keeps, then each
/// line of a login keymap file of the Xinit family that adds some.
fn x11_options(world: &World<'_>) -> Result<Vec<Options>, CheckError> {
    let keymap = keyboard::x11_keymap(&world.cx.fs, world.home.as_deref())?;
    let mut out = Vec::new();
    let kept: Vec<&str> = keymap
        .options
        .iter()
        .filter(|o| o.file.is_none())
        .map(|o| o.name.as_str())
        .collect();
    if !kept.is_empty() {
        let localed = keyboard::localed_settings(&world.cx.fs)?
            .and_then(|mut found| found.remove("XKBOPTIONS"));
        if let Some(a) = localed {
            let name = keyboard::localed_options_name(&a.path);
            out.push(Options::File {
                path: a.path.clone(),
                line: a.line,
                note: format!("{name}={}", a.value),
                what: format!("{name} in {}", a.path),
                value: kept.join(","),
            });
        }
    }
    let mut places: Vec<(&(String, u32), Vec<&keyboard::xkbmap::XkbOption>)> = Vec::new();
    for option in &keymap.options {
        let Some(place) = &option.file else {
            continue;
        };
        match places.iter_mut().find(|(known, _)| *known == place) {
            Some((_, list)) => list.push(option),
            None => places.push((place, vec![option])),
        }
    }
    for ((path, line), list) in places {
        let mut written: Vec<&str> = list.iter().map(|o| o.written.as_str()).collect();
        written.dedup();
        let names: Vec<&str> = list.iter().map(|o| o.name.as_str()).collect();
        out.push(Options::File {
            path: path.clone(),
            line: *line,
            note: written.join(" "),
            what: path.clone(),
            value: names.join(","),
        });
    }
    Ok(out)
}

/// Whether the first half already reports a schema, path and key with one
/// of the accelerators, in the session at hand.
type IsKnown<'a> = &'a dyn Fn(&str, &str, &str, &[Accel]) -> bool;

/// The layout-switch options of a session that take a binding's
/// combination.
fn option_proposals(
    world: &World<'_>,
    desktop: &mut Desktop<'_>,
    session: &SessionInfo,
    candidates: &[Candidate<'_>],
    is_known: IsKnown<'_>,
) -> Result<Vec<Proposal>, CheckError> {
    let mut out = Vec::new();
    for options in session_options(world, desktop, session)? {
        out.extend(source_proposals(
            world, session, candidates, is_known, options,
        ));
    }
    Ok(out)
}

/// The layout-switch options of one source that take a binding's
/// combination.
fn source_proposals(
    world: &World<'_>,
    session: &SessionInfo,
    candidates: &[Candidate<'_>],
    is_known: IsKnown<'_>,
    options: Options,
) -> Vec<Proposal> {
    let wm = crate::wm_view::wm_name(session.session);
    let list: Vec<(usize, String)> = match &options {
        Options::Gnome { resolved, .. } => entries(&resolved.value)
            .into_iter()
            .map(|(i, s)| (i, s.to_owned()))
            .collect(),
        Options::File { value, .. } => value
            .split(',')
            .map(|s| s.trim().to_owned())
            .enumerate()
            .collect(),
    };
    // Each option's entries, in the order first met.
    let mut groups: BTreeMap<Accel, (String, BTreeSet<usize>)> = BTreeMap::new();
    let mut order = Vec::new();
    for (index, option) in &list {
        let Some(accel) = Accel::of_xkb_option(option) else {
            continue;
        };
        groups
            .entry(accel)
            .or_insert_with(|| {
                order.push(accel);
                (option.clone(), BTreeSet::new())
            })
            .1
            .insert(*index);
    }
    let mut out = Vec::new();
    for accel in order {
        let (option, indices) = &groups[&accel];
        let hits: Vec<&Candidate<'_>> = candidates.iter().filter(|c| c.accel == accel).collect();
        if hits.is_empty() {
            continue;
        }
        let bindings = bindings_phrase(&hits);
        let combo = accel.label();
        let proposal = match &options {
            Options::Gnome {
                schema_key: (schema_id, key_name),
                resolved,
            } => {
                if !from_database(&resolved.origin) && !hits.iter().any(|c| c.provenance.user) {
                    continue;
                }
                let Some((schema, key)) = world.key(schema_id, key_name) else {
                    continue;
                };
                let path = schema.path.clone().unwrap_or_default();
                if is_known(schema_id, &path, key_name, &[accel]) {
                    continue;
                }
                let label = format!("{schema_id} {key_name}");
                let remaining = without(&resolved.value, indices);
                let repair = command_repair(
                    resolved,
                    world,
                    set_command(schema, &path, key_name, &remaining),
                    undo_command(world, schema, &path, key),
                );
                let mut evidence = vec![origin_evidence(
                    &resolved.origin,
                    format!("{label} = {}", resolved.value.print()),
                )];
                for hit in &hits {
                    evidence.extend(candidate_evidence(hit));
                }
                let fix = fix_summary(&repair, "Remove the option from the GNOME setting.");
                Proposal {
                    finding: finding(
                        Shortcuts::ID,
                        Severity::Warning,
                        FixClass::Guided,
                        &[session.session],
                        format!(
                            "{label} holds {option}, which makes {combo} switch the keyboard layout in the {wm} session, the combination of {bindings}: the keymap takes the combination, so the binding does not run"
                        ),
                        evidence,
                        fix,
                    ),
                    repair,
                }
            }
            Options::File {
                path,
                line,
                note,
                what,
                ..
            } => {
                let mut evidence =
                    vec![Evidence::file(path).at_line(*line).with_note(note.clone())];
                for hit in &hits {
                    evidence.extend(candidate_evidence(hit));
                }
                Proposal {
                    finding: finding(
                        Shortcuts::ID,
                        Severity::Warning,
                        FixClass::ReportOnly,
                        &[session.session],
                        format!(
                            "The XKB option {option} ({what}) makes {combo} switch the keyboard layout in the {wm} session, the combination of {bindings}: the keymap takes the combination, so the binding does not run"
                        ),
                        evidence,
                        format!(
                            "Remove {option} from {what}, or give the binding another combination."
                        ),
                    ),
                    repair: Repair::None,
                }
            }
        };
        out.push(proposal);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inputd_reads_accelerators_its_own_way() {
        let t = inputd_accel("<Primary><Alt>t").unwrap();
        assert_eq!(t.accel, Accel::parse("<Control><Alt>t").unwrap());
        assert!(!t.release);
        // <Meta> is Alt for regolith-inputd, unlike GTK.
        assert_eq!(
            inputd_accel("<META>x").unwrap().accel,
            Accel::parse("<Alt>x").unwrap()
        );
        let r = inputd_accel("<release><Control>Print").unwrap();
        assert!(r.release);
        assert_eq!(r.label(), "<Release><Control>Print");
        for bad in [
            "",
            "<Super>",
            "<Lock>a",
            "<Super> y",
            "<Super>a+b",
            "<Super>return",
        ] {
            assert_eq!(inputd_accel(bad), None, "{bad:?}");
        }
        assert_eq!(inputd_accel("<Super>Prior"), inputd_accel("<Super>Page_Up"));
        assert_eq!(
            inputd_accel("<SUPER>Return").unwrap().accel.label(),
            "<Super>Return"
        );
    }

    #[test]
    fn inputd_keeps_shift_and_hyper_as_distinct_modifiers() {
        for (text, mods) in [
            ("<sHiFt>Tab", accel_bits::SHIFT),
            ("<HyPeR>Tab", accel_bits::HYPER),
            ("<HyPeR><sHiFt>Tab", accel_bits::SHIFT | accel_bits::HYPER),
        ] {
            let parsed = inputd_accel(text).expect("inputd accepts Shift and Hyper tags");
            assert_eq!(parsed.accel.mods, mods, "{text}");
            assert_eq!(parsed.accel.keysym, Accel::parse("Tab").unwrap().keysym);
            assert!(!parsed.release);
        }
    }

    #[test]
    fn values_lose_only_the_entries_given() {
        let list = Value::Array(
            doctor_core::gvariant::Type::parse("as").unwrap(),
            vec![
                Value::String("XF86AudioRaiseVolume".into()),
                Value::String("<Ctrl>XF86AudioRaiseVolume".into()),
            ],
        );
        assert_eq!(
            without(&list, &BTreeSet::from([0])).print(),
            "['<Ctrl>XF86AudioRaiseVolume']"
        );
        assert_eq!(without(&list, &BTreeSet::from([0, 1])).print(), "@as []");
        assert_eq!(
            without(&Value::String("<Super>Return".into()), &BTreeSet::from([0])).print(),
            "''"
        );
    }

    #[test]
    fn the_mirrored_keys_are_those_of_inputd_0_6_1() {
        assert_eq!(MIRRORED.iter().filter(|(_, locked)| *locked).count(), 9);
        let locked: Vec<&str> = MIRRORED
            .iter()
            .filter(|(_, l)| *l)
            .map(|(k, _)| *k)
            .collect();
        assert_eq!(locked.first(), Some(&"volume-mute"));
        assert_eq!(locked.last(), Some(&"next"));
        assert!(!MIRRORED.iter().any(|(k, _)| *k == "eject"));
    }
}
