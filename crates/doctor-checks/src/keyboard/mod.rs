//! The keyboard layouts each session settles on, and the checks that read
//! them together with the binding scan of [`doctor_core::wm`]:
//!
//! - KBD-002: bindings that cannot be pressed, or that collide, in the
//!   session's layouts;
//! - KBD-003: layouts claimed by places that fight each other;
//! - PWR-003: media keys that die on the lock screen, and lock programs
//!   that cannot be found.
//!
//! # Which layouts a session gets
//!
//! - **i3**: the GNOME `sources` list, mapped as below, with the GNOME
//!   `xkb-options`, when gnome-flashback's `input-sources` setting is true
//!   and the list has entries; else localed's layout, variant, options and
//!   model when its file sets a layout; else `us`. localed's file follows
//!   the package system: on dpkg systems `XKBLAYOUT`, `XKBVARIANT`,
//!   `XKBOPTIONS` and `XKBMODEL` of `/etc/default/keyboard`; on rpm
//!   systems the same keys of `/etc/vconsole.conf` when it assigns any
//!   `XKB*` key, otherwise the `Option "XkbLayout"`, `"XkbVariant"`,
//!   `"XkbOptions"` and `"XkbModel"` lines of the `InputClass` sections of
//!   `/etc/X11/xorg.conf.d/00-keyboard.conf`. Only the chosen file is read,
//!   so a field it lacks stays empty (the model then defaults to `pc105`).
//!   On the Xinit start-up family, whose `xinitrc-common` hands
//!   `/etc/X11/Xkbmap` and then `~/.Xkbmap` to `setxkbmap` at login, those
//!   files are layered over localed's settings (or `us`) as setxkbmap
//!   layers them ([`xkbmap`]); the origin becomes the file and line of the
//!   layout word when a file gives a layout. The GNOME list still wins
//!   when it is in force.
//! - **sway**: the GNOME list when it has entries and `regolith-inputd` is
//!   installed, with the GNOME `xkb-options` when that list has entries and
//!   sway's own options otherwise; else sway's own settings when a line
//!   sets `xkb_layout`; else the `XKB_DEFAULT_*` variables of the
//!   environment rule when `XKB_DEFAULT_LAYOUT` is assigned; else `us`.
//!   Sway's own settings are, field by field, those of the last
//!   `input type:keyboard` line setting the field, or else of the last
//!   `input *` line setting it.
//!
//! The GNOME list maps as regolith-inputd maps it: an `xkb` source is
//! `layout` or `layout+variant`; an `ibus` source takes the `<layout>` of
//! its engine's description under `/usr/share/ibus/component/` (`us` when
//! there is none, or when it is empty or `default`); other sources are
//! skipped, and with nothing left the layout is `us`.

mod bindings;
mod lock;
mod press;
pub(crate) mod remap;
pub(crate) use remap::reports_x11_gesture_program;
pub(crate) mod sources;
pub(crate) mod xkbmap;

pub(crate) use bindings::evidence as binding_evidence;

use std::collections::BTreeMap;

use doctor_core::gsettings::Resolved;
use doctor_core::gvariant::Value;
use doctor_core::installed::PackageSystem;
use doctor_core::markup;
use doctor_core::resources::{self, Assignment};
use doctor_core::xkb::{self, Keymap, Rmlvo, XkbError};
use doctor_core::{CheckError, Context, FileKind, RootFs, Session};

use crate::desktop::{Desktop, desktop_checks};
use crate::wm_view::{InputSetting, WmConfig};

pub(crate) use remap::checks as remap_checks;

const SESSIONS: &[Session] = &[Session::I3, Session::Sway];

/// The GNOME schema of the input sources.
const INPUT_SOURCES: &str = "org.gnome.desktop.input-sources";
/// gnome-flashback's schema, whose `input-sources` key hands it the
/// layouts on X11.
const FLASHBACK: &str = "org.gnome.gnome-flashback";
/// localed's keyboard file on dpkg systems (rpm systems: see
/// [`localed_settings`]).
const LOCALED: &str = "/etc/default/keyboard";
/// The IBus engine descriptions.
const IBUS_COMPONENTS: &str = "/usr/share/ibus/component";

desktop_checks! {
    /// KBD-002: bindings the session's layouts cannot press, or press
    /// together. See `docs/checks/KBD-002.md`.
    UnreachableBindings = Kbd 2, Guided, SESSIONS, files: true, commands: false, "Bindings use keys the active keyboard layout does not have", bindings::evaluate;
    /// KBD-003: keyboard layouts set in places that fight. See
    /// `docs/checks/KBD-003.md`.
    LayoutConflicts = Kbd 3, Guided, SESSIONS, files: false, commands: true, "Keyboard layout set in several places that disagree", sources::evaluate;
    /// PWR-003: media keys dead on the lock screen and missing lock
    /// programs. See `docs/checks/PWR-003.md`.
    LockSafety = Pwr 3, ReportOnly, SESSIONS, files: false, commands: false, "Lock and brightness safety", lock::evaluate;
}

/// The primary binding locations KBD-002 reports for one session.
pub(crate) fn reported_bindings(
    cx: &Context,
    session: Session,
) -> Result<std::collections::HashSet<doctor_core::wm::Origin>, CheckError> {
    let mut desktop = Desktop::load(cx)?;
    Ok(bindings::evaluate_sessions(&mut desktop, &[session])?
        .into_iter()
        .filter_map(|p| {
            let evidence = p.finding.evidence.into_iter().next()?;
            Some(doctor_core::wm::Origin {
                path: evidence.path?,
                line: evidence.line?,
            })
        })
        .collect())
}

/// The place a session's layouts come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OriginKind {
    /// The GNOME input sources.
    Gnome,
    /// localed's file: `/etc/default/keyboard` on dpkg systems,
    /// `/etc/vconsole.conf` or `/etc/X11/xorg.conf.d/00-keyboard.conf` on
    /// rpm systems.
    Localed,
    /// An X11 login keymap file of the Xinit family: `/etc/X11/Xkbmap` or
    /// `~/.Xkbmap`.
    Xkbmap,
    /// A sway `input type:keyboard` line.
    SwayType,
    /// A sway `input *` line.
    SwayAll,
    /// The `XKB_DEFAULT_*` variables.
    Environment,
    /// Nothing: `us`.
    Default,
}

impl OriginKind {
    /// The word for the kind in the JSON documents.
    pub fn as_str(self) -> &'static str {
        match self {
            OriginKind::Gnome => "gnome",
            OriginKind::Localed => "localed",
            OriginKind::Xkbmap => "xkbmap",
            OriginKind::SwayType => "sway-type",
            OriginKind::SwayAll => "sway-all",
            OriginKind::Environment => "environment",
            OriginKind::Default => "default",
        }
    }
}

/// Where a session's layouts come from: the kind, and the file and line
/// that set them when there is one (a database has no line).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Origin {
    /// The kind of place.
    pub kind: OriginKind,
    /// The file, as a path inside the root.
    pub path: Option<String>,
    /// The line.
    pub line: Option<u32>,
}

impl Origin {
    fn new(kind: OriginKind, path: &str, line: Option<u32>) -> Origin {
        Origin {
            kind,
            path: Some(path.to_owned()),
            line,
        }
    }

    fn of_assignment(kind: OriginKind, assignment: &Assignment) -> Origin {
        Origin::new(kind, &assignment.path, Some(assignment.line))
    }

    fn of_input(input: &InputSetting) -> Origin {
        let kind = if input.identifier == "*" {
            OriginKind::SwayAll
        } else {
            OriginKind::SwayType
        };
        Origin::new(kind, &input.place.path, Some(input.place.line))
    }

    /// The origin for messages: the kind, and the file and line.
    pub fn describe(&self) -> String {
        match (&self.path, self.line) {
            (Some(path), Some(line)) => format!("{} ({path}:{line})", self.kind.as_str()),
            (Some(path), None) => format!("{} ({path})", self.kind.as_str()),
            _ => self.kind.as_str().to_owned(),
        }
    }
}

/// The layouts a session settles on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionLayout {
    /// The session.
    pub session: Session,
    /// Where the layouts come from.
    pub origin: Origin,
    /// The request, as the origin makes it (defaults not filled in).
    pub rmlvo: Rmlvo,
}

impl SessionLayout {
    /// The first layout and its variant.
    pub fn first(&self) -> (String, String) {
        xkb::with_defaults(self.rmlvo.clone())
            .layouts()
            .into_iter()
            .next()
            .unwrap_or_default()
    }
}

/// The layouts of each of `sessions`, whether installed or not.
pub fn session_layouts(
    cx: &Context,
    sessions: &[Session],
) -> Result<Vec<SessionLayout>, CheckError> {
    let mut desktop = Desktop::load(cx)?;
    sessions
        .iter()
        .map(|&session| resolve(&mut desktop, session))
        .collect()
}

/// A compiled request; `None` when the rules file is missing.
pub(crate) fn compile(fs: &RootFs, rmlvo: &Rmlvo) -> Result<Option<Keymap>, CheckError> {
    match xkb::compile(fs, rmlvo) {
        Ok(keymap) => Ok(Some(keymap)),
        Err(XkbError::Fs(e)) => Err(e.into()),
        Err(XkbError::NoRules(_) | XkbError::Include(_)) => Ok(None),
    }
}

/// The effective value of a key of a non-relocatable schema in a session;
/// `None` when the schema or key does not exist.
pub(crate) fn gnome_value(
    desktop: &mut Desktop<'_>,
    session: Session,
    schema: &str,
    key: &str,
) -> Result<Option<Resolved>, CheckError> {
    let desktops = desktop
        .session(session)
        .map(|s| s.desktops.clone())
        .unwrap_or_default();
    let settings = desktop.settings()?;
    let Some((schema, key)) = settings.key(schema, key) else {
        return Ok(None);
    };
    let Some(path) = schema.path.as_deref() else {
        return Ok(None);
    };
    Ok(Some(settings.resolve(schema, path, key, &desktops)))
}

/// A GNOME input source: its type (`xkb`, `ibus`, …) and its id.
type Source = (String, String);

/// The session's effective GNOME `sources`, when the list has entries.
pub(crate) fn gnome_sources(
    desktop: &mut Desktop<'_>,
    session: Session,
) -> Result<Option<(Resolved, Vec<Source>)>, CheckError> {
    let Some(resolved) = gnome_value(desktop, session, INPUT_SOURCES, "sources")? else {
        return Ok(None);
    };
    let pairs = source_pairs(&resolved.value);
    Ok((!pairs.is_empty()).then_some((resolved, pairs)))
}

/// The entries of an `a(ss)` value.
fn source_pairs(value: &Value) -> Vec<Source> {
    let Value::Array(_, items) = value else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| match item {
            Value::Tuple(fields) => match fields.as_slice() {
                [kind, id] => Some((kind.as_str()?.to_owned(), id.as_str()?.to_owned())),
                _ => None,
            },
            _ => None,
        })
        .collect()
}

/// Whether gnome-flashback manages the layouts in the i3 session.
pub(crate) fn flashback_input_sources(desktop: &mut Desktop<'_>) -> Result<bool, CheckError> {
    Ok(
        gnome_value(desktop, Session::I3, FLASHBACK, "input-sources")?
            .is_some_and(|r| r.value == Value::Bool(true)),
    )
}

/// Whether the GNOME list sets the session's layouts.
pub(crate) fn gnome_in_force(
    desktop: &mut Desktop<'_>,
    session: Session,
) -> Result<bool, CheckError> {
    let applies = match session {
        Session::I3 => flashback_input_sources(desktop)?,
        Session::Sway => desktop.has_package("regolith-inputd")?,
        Session::Gnome => false,
    };
    Ok(applies && gnome_sources(desktop, session)?.is_some())
}

/// The session's GNOME `xkb-options`, joined with commas.
fn gnome_options(desktop: &mut Desktop<'_>, session: Session) -> Result<String, CheckError> {
    Ok(gnome_value(desktop, session, INPUT_SOURCES, "xkb-options")?
        .and_then(|r| r.value.as_strs().map(|list| list.join(",")))
        .unwrap_or_default())
}

/// Sway's own keyboard settings, field by field: the last
/// `input type:keyboard` line setting it, else the last `input *` line.
pub(crate) fn sway_own<'c>(config: &'c WmConfig, key: &str) -> Option<&'c InputSetting> {
    let last = |identifier: &str| {
        config
            .inputs
            .iter()
            .rev()
            .find(|i| i.identifier == identifier && i.key == key)
    };
    last("type:keyboard").or_else(|| last("*"))
}

/// Maps GNOME sources to layouts and variants.
pub(crate) fn map_sources(
    fs: &RootFs,
    pairs: &[(String, String)],
) -> Result<(Vec<String>, Vec<String>), CheckError> {
    let mut engines = None;
    let (mut layouts, mut variants) = (Vec::new(), Vec::new());
    for (kind, id) in pairs {
        let (layout, variant) = match kind.as_str() {
            "xkb" => match id.split_once('+') {
                Some((layout, variant)) => (layout.to_owned(), variant.to_owned()),
                None => (id.clone(), String::new()),
            },
            "ibus" => {
                let engines = match &mut engines {
                    Some(engines) => engines,
                    None => engines.insert(ibus_engines(fs)?),
                };
                let layout = engines.get(id).cloned().unwrap_or_else(|| "us".to_owned());
                (layout, String::new())
            }
            _ => continue,
        };
        if layout.is_empty() {
            continue;
        }
        layouts.push(layout);
        variants.push(variant);
    }
    if layouts.is_empty() {
        layouts.push("us".to_owned());
        variants.push(String::new());
    }
    Ok((layouts, variants))
}

/// What the installed IBus component descriptions tell us about engines.
#[derive(Default)]
pub(crate) struct IbusComponents {
    layouts: BTreeMap<String, String>,
    command_listed: bool,
}

impl IbusComponents {
    pub(crate) fn might_provide(&self, engine: &str) -> bool {
        self.command_listed || self.layouts.contains_key(engine)
    }
}

fn ibus_engines(fs: &RootFs) -> Result<BTreeMap<String, String>, CheckError> {
    Ok(ibus_components(fs)?.layouts)
}

/// The first static description supplies the layout for each engine.
/// Command-listed engines have no statically knowable names.
pub(crate) fn ibus_components(fs: &RootFs) -> Result<IbusComponents, CheckError> {
    let mut components = IbusComponents::default();
    for name in fs.read_dir(IBUS_COMPONENTS)? {
        let path = format!("{IBUS_COMPONENTS}/{name}");
        if !name.ends_with(".xml") || fs.kind(&path)? != FileKind::File {
            continue;
        }
        let Some(document) = fs
            .read_to_string(&path)?
            .and_then(|t| markup::parse(&t).ok())
        else {
            continue;
        };
        for list in document.elements().filter(|e| e.name == "engines") {
            components.command_listed |= list.attribute("exec").is_some();
            for engine in list.elements().filter(|e| e.name == "engine") {
                let text = |tag: &str| {
                    engine
                        .elements()
                        .find(|e| e.name == tag)
                        .map(|e| e.text().trim().to_owned())
                };
                let Some(engine_name) = text("name") else {
                    continue;
                };
                let layout = text("layout")
                    .filter(|l| !l.is_empty() && l != "default")
                    .unwrap_or_else(|| "us".to_owned());
                components.layouts.entry(engine_name).or_insert(layout);
            }
        }
    }
    Ok(components)
}

/// The layouts a session settles on.
pub(crate) fn resolve(
    desktop: &mut Desktop<'_>,
    session: Session,
) -> Result<SessionLayout, CheckError> {
    let gnome = if gnome_in_force(desktop, session)? {
        gnome_sources(desktop, session)?
    } else {
        None
    };
    if let Some((resolved, pairs)) = gnome {
        let (layouts, variants) = map_sources(&desktop.cx.fs, &pairs)?;
        let mut options = gnome_options(desktop, session)?;
        let mut model = String::new();
        if session == Session::Sway {
            let config = desktop.wm(session)?;
            if options.is_empty() {
                options = sway_own(config, "xkb_options")
                    .map(|i| i.value.clone())
                    .unwrap_or_default();
            }
            model = sway_own(config, "xkb_model")
                .map(|i| i.value.clone())
                .unwrap_or_default();
        }
        return Ok(SessionLayout {
            session,
            origin: Origin::new(
                OriginKind::Gnome,
                resolved.origin.path(),
                resolved.origin.line(),
            ),
            rmlvo: Rmlvo {
                model,
                layout: layouts.join(","),
                variant: joined_variants(&variants),
                options,
                ..Rmlvo::default()
            },
        });
    }
    let (origin, rmlvo) = match session {
        Session::Sway => sway_layout(desktop)?.unwrap_or_else(default_layout),
        _ => {
            let keymap = x11_keymap(&desktop.cx.fs, desktop.home())?;
            (keymap.origin, keymap.rmlvo)
        }
    };
    Ok(SessionLayout {
        session,
        origin,
        rmlvo,
    })
}

/// No setting at all: `us`.
fn default_layout() -> (Origin, Rmlvo) {
    let origin = Origin {
        kind: OriginKind::Default,
        path: None,
        line: None,
    };
    (origin, Rmlvo::default())
}

/// The X11 keymap when the GNOME list is not in force: localed's settings
/// when its file sets a layout, else `us`, with the login's keymap files of
/// the Xinit family layered over them ([`xkbmap::files`]).
pub(crate) fn x11_keymap(fs: &RootFs, home: Option<&str>) -> Result<xkbmap::Layered, CheckError> {
    let (origin, rmlvo) = localed_layout(fs)?.unwrap_or_else(default_layout);
    Ok(xkbmap::Layered::new(origin, rmlvo).apply_all(&xkbmap::files(fs, home)?))
}

/// Variants by position, or nothing when every one is empty.
fn joined_variants(variants: &[String]) -> String {
    if variants.iter().all(String::is_empty) {
        String::new()
    } else {
        variants.join(",")
    }
}

/// localed's keyboard settings, keyed `XKBLAYOUT`, `XKBMODEL`,
/// `XKBVARIANT` and `XKBOPTIONS`, from the file localed keeps them in on
/// the root's package system: `/etc/default/keyboard` on dpkg systems; on
/// rpm systems `/etc/vconsole.conf` when it assigns any `XKB*` key, else
/// the `InputClass` options of `/etc/X11/xorg.conf.d/00-keyboard.conf`
/// (KBD-012's reader). Only the chosen file is read; it counts only when
/// it gives a layout.
pub(crate) fn localed_settings(
    fs: &RootFs,
) -> Result<Option<BTreeMap<String, Assignment>>, CheckError> {
    let found = match PackageSystem::of(fs)? {
        PackageSystem::Dpkg => resources::assignments(fs, LOCALED)?,
        PackageSystem::Rpm => remap::localed::rpm_settings(fs)?,
    };
    Ok(found.contains_key("XKBLAYOUT").then_some(found))
}

/// The name of the options key in a localed file, as that file spells it.
pub(crate) fn localed_options_name(path: &str) -> &'static str {
    if remap::localed::is_inputclass(path) {
        "XkbOptions"
    } else {
        "XKBOPTIONS"
    }
}

/// localed's settings, when the chosen file sets a layout.
fn localed_layout(fs: &RootFs) -> Result<Option<(Origin, Rmlvo)>, CheckError> {
    let Some(mut found) = localed_settings(fs)? else {
        return Ok(None);
    };
    let Some(layout) = found.remove("XKBLAYOUT") else {
        return Ok(None);
    };
    let mut take = |name: &str| found.remove(name).map(|a| a.value).unwrap_or_default();
    let rmlvo = Rmlvo {
        variant: take("XKBVARIANT"),
        options: take("XKBOPTIONS"),
        model: take("XKBMODEL"),
        layout: layout.value.clone(),
        ..Rmlvo::default()
    };
    Ok(Some((
        Origin::of_assignment(OriginKind::Localed, &layout),
        rmlvo,
    )))
}

/// Sway's own settings when a line sets `xkb_layout`, else the
/// environment's when it assigns `XKB_DEFAULT_LAYOUT`.
fn sway_layout(desktop: &mut Desktop<'_>) -> Result<Option<(Origin, Rmlvo)>, CheckError> {
    let config = desktop.wm(Session::Sway)?;
    if let Some(layout) = sway_own(config, "xkb_layout") {
        let field = |key: &str| {
            sway_own(config, key)
                .map(|i| i.value.clone())
                .unwrap_or_default()
        };
        let rmlvo = Rmlvo {
            layout: layout.value.clone(),
            variant: field("xkb_variant"),
            options: field("xkb_options"),
            model: field("xkb_model"),
            ..Rmlvo::default()
        };
        return Ok(Some((Origin::of_input(layout), rmlvo)));
    }
    let mut env = resources::xkb_environment(&desktop.cx.fs, desktop.home())?;
    let Some(layout) = env.remove("XKB_DEFAULT_LAYOUT") else {
        return Ok(None);
    };
    let mut take = |name: &str| env.remove(name).map(|a| a.value).unwrap_or_default();
    let rmlvo = Rmlvo {
        variant: take("XKB_DEFAULT_VARIANT"),
        options: take("XKB_DEFAULT_OPTIONS"),
        model: take("XKB_DEFAULT_MODEL"),
        layout: layout.value.clone(),
        ..Rmlvo::default()
    };
    Ok(Some((
        Origin::of_assignment(OriginKind::Environment, &layout),
        rmlvo,
    )))
}

#[cfg(test)]
mod tests;
