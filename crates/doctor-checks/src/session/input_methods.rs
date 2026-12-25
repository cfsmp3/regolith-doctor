//! Input sources, daemon startup and layout switch keys in Regolith.

use std::collections::HashSet;
use std::path::Path;

use doctor_core::accel::Accel;
use doctor_core::fix::{Edit, FileEdit, Proposal, Repair};
use doctor_core::gsettings::Resolved;
use doctor_core::session::settings::Layers;
use doctor_core::session::{autostart, programs};
use doctor_core::wm::{self, lines::split_args};
use doctor_core::xres::session::{self, HomeFiles};
use doctor_core::{CheckError, Evidence, FileKind, Finding, FixClass, RootFs, Session, Severity};

use super::env_vars::im_config_selection;
use super::{
    I3, IbusDaemon, IbusOptIn, IbusSource, InputMethodStart, LayoutSwitchKeys, SWAY, World, at,
    finding,
};
use crate::desktop::Desktop;
use crate::keyboard::{self, IbusComponents};
use crate::pkg::features::{drop_criteria, split_commands};
use crate::power::units::{self, SessionUnit};
use crate::settings::{WM_KEYBINDINGS, accels, binding_accel, note, origin_evidence};

const FLASHBACK: &str = "/usr/bin/gnome-flashback";
const FLASHBACK_SPAWNS: &[u8] = b"Failed to launch ibus-daemon";
const INPUTD: &str = "/usr/bin/regolith-inputd";
pub(crate) const IBUS_RESOURCE: &str = "regolith.experimental.ibus";
const INPUTD_KEYS: &[u8] = b"nop regolith-inputd";
const IBUS_UNIT: &str = "org.freedesktop.IBus.session.GNOME.service";

pub(crate) fn marker(fs: &RootFs, path: &str, marker: &[u8]) -> Result<Option<bool>, CheckError> {
    Ok(markers(fs, path, [marker])?.map(|[present]| present))
}

pub(crate) fn markers<const N: usize>(
    fs: &RootFs,
    path: &str,
    markers: [&[u8]; N],
) -> Result<Option<[bool; N]>, CheckError> {
    if fs.kind(path)? != FileKind::File {
        return Ok(None);
    }
    Ok(fs
        .read(path)?
        .map(|bytes| markers.map(|marker| bytes.windows(marker.len()).any(|w| w == marker))))
}

/// The installed input daemon knows how to read the opt-in resource.
pub(crate) fn has_ibus_opt_in(fs: &RootFs) -> Result<bool, CheckError> {
    Ok(marker(fs, INPUTD, IBUS_RESOURCE.as_bytes())? == Some(true))
}

fn opt_in_enabled(value: &[u8]) -> bool {
    value.trim_ascii().eq_ignore_ascii_case(b"true")
}

pub(super) fn sway_resources(world: &World) -> session::Resolved {
    let home = world.inputs.home.as_deref().map(HomeFiles::new);
    session::resolve_in(
        &world.inputs.fs,
        home.as_ref(),
        Session::Sway,
        &Layers::for_context(&world.cx, Session::Sway),
    )
}

struct Sources {
    setting: Resolved,
    engines: Vec<String>,
}

impl Sources {
    fn evidence(&self) -> Evidence {
        origin_evidence(
            &self.setting.origin,
            note(
                "org.gnome.desktop.input-sources",
                "sources",
                &self.setting.value,
            ),
        )
    }
}

fn ibus_sources(
    desktop: &mut Desktop<'_>,
    session: Session,
) -> Result<Option<Sources>, CheckError> {
    let Some((setting, entries)) = keyboard::gnome_sources(desktop, session)? else {
        return Ok(None);
    };
    let engines: Vec<_> = entries
        .into_iter()
        .filter_map(|(kind, id)| (kind == "ibus").then_some(id))
        .collect();
    Ok((!engines.is_empty()).then_some(Sources { setting, engines }))
}

fn flashback_manages_sources(desktop: &mut Desktop<'_>) -> Result<bool, CheckError> {
    Ok(desktop
        .session(Session::I3)
        .is_some_and(|s| s.requires("gnome-flashback"))
        && keyboard::flashback_input_sources(desktop)?)
}

fn model_exists(world: &World, session: Session) -> bool {
    world.models.iter().any(|m| m.spec.session == session)
}

enum EngineAvailability {
    NoIbus,
    Installed(IbusComponents),
}

impl EngineAvailability {
    fn read(world: &World) -> Result<Self, CheckError> {
        if world.inputs.is_installed("ibus") {
            Ok(Self::Installed(keyboard::ibus_components(
                &world.inputs.fs,
            )?))
        } else {
            Ok(Self::NoIbus)
        }
    }

    fn problem(&self, engine: &str) -> Option<&'static str> {
        match self {
            Self::NoIbus => Some("the ibus package is not installed"),
            Self::Installed(components) if !components.might_provide(engine) => {
                Some("the engine has no installed IBus component")
            }
            Self::Installed(_) => None,
        }
    }
}

/// KBD-006.
pub(super) fn unavailable(world: &World) -> Result<Vec<Finding>, CheckError> {
    let mut desktop = Desktop::load(&world.cx)?;
    let mut availability = None;
    let mut out = Vec::new();
    for model in &world.models {
        let session = model.spec.session;
        let applies = match session {
            Session::I3 => flashback_manages_sources(&mut desktop)?,
            Session::Sway => world.inputs.is_installed("regolith-inputd"),
            Session::Gnome => false,
        };
        if !applies {
            continue;
        }
        let Some(sources) = ibus_sources(&mut desktop, session)? else {
            continue;
        };
        let availability = match &availability {
            Some(availability) => availability,
            None => availability.insert(EngineAvailability::read(world)?),
        };
        for engine in &sources.engines {
            if let Some(problem) = availability.problem(engine) {
                out.push(finding(
                    IbusSource::ID,
                    Severity::Warning,
                    &[session],
                    format!("IBus source {engine:?} cannot type: {problem}"),
                    vec![sources.evidence()],
                    FixClass::ReportOnly,
                    "Install the missing package or engine, or remove the source in Settings.",
                ));
            }
        }
    }
    Ok(out)
}

fn ibus_unit(world: &World) -> Result<SessionUnit, CheckError> {
    Ok(units::session_unit(
        &world.inputs.fs,
        world.inputs.home.as_deref(),
        IBUS_UNIT,
        "regolith-x11",
    )?)
}

/// KBD-007.
pub(super) fn daemon(world: &World) -> Result<Vec<Finding>, CheckError> {
    Ok(daemon_fixes(world)?
        .into_iter()
        .map(|proposal| proposal.finding)
        .collect())
}

pub(super) fn daemon_fixes(world: &World) -> Result<Vec<Proposal>, CheckError> {
    if !model_exists(world, Session::I3) || !world.inputs.is_installed("ibus") {
        return Ok(Vec::new());
    }
    let Some(spawns) = marker(&world.inputs.fs, FLASHBACK, FLASHBACK_SPAWNS)? else {
        return Ok(Vec::new());
    };
    let mut desktop = Desktop::load(&world.cx)?;
    if !flashback_manages_sources(&mut desktop)? {
        return Ok(Vec::new());
    }
    let Some(sources) = ibus_sources(&mut desktop, Session::I3)? else {
        return Ok(Vec::new());
    };
    let (path, line, why, movable) = match (spawns, ibus_unit(world)?) {
        (
            true,
            SessionUnit::Ready {
                path,
                steps_aside: false,
            },
        ) => {
            return Ok(vec![Proposal::manual(finding(
                IbusDaemon::ID, Severity::Info, I3,
                "GNOME Flashback starts IBus itself, so the session unit fails when it tries to take the same bus name.".into(),
                vec![Evidence::file(path), sources.evidence()],
                FixClass::ReportOnly,
                "Use a session unit that checks for an existing IBus daemon before starting.",
            ))]);
        }
        (false, SessionUnit::Missing(path)) => {
            (path, None, "the daemon unit is missing".into(), false)
        }
        (false, SessionUnit::Masked(path)) => {
            (path, None, "the daemon unit is masked".into(), true)
        }
        (false, SessionUnit::Skipped(condition)) => (
            condition.path,
            Some(condition.line),
            format!(
                "the daemon unit's condition {:?} excludes this session",
                condition.value
            ),
            true,
        ),
        _ => return Ok(Vec::new()),
    };
    let in_home = world
        .inputs
        .home
        .as_deref()
        .is_some_and(|home| Path::new(&path).starts_with(home));
    let (class, advice, repair) = if movable && in_home {
        let to = format!("{path}{}", units::DISABLED_SUFFIX);
        (
            FixClass::Guided,
            format!("Move {path} to {to}; regolith-doctor undo puts it back."),
            Repair::Edits(vec![FileEdit {
                path: path.clone(),
                edit: if world.inputs.fs.is_link(&path)? {
                    Edit::MoveLink { to }
                } else {
                    Edit::Move { to }
                },
            }]),
        )
    } else {
        (
            FixClass::ReportOnly,
            format!("Restore a working IBus session unit; check {path}."),
            Repair::None,
        )
    };
    Ok(vec![Proposal {
        finding: finding(
            IbusDaemon::ID,
            Severity::Error,
            I3,
            format!(
                "X11 IBus sources cannot type because {why} and GNOME Flashback does not start IBus."
            ),
            vec![at(&path, line), sources.evidence()],
            class,
            advice,
        ),
        repair,
    }])
}

/// KBD-008.
pub(super) fn opt_in(world: &World) -> Result<Vec<Finding>, CheckError> {
    if !model_exists(world, Session::Sway)
        || !world.inputs.is_installed("regolith-inputd")
        || !has_ibus_opt_in(&world.inputs.fs)?
    {
        return Ok(Vec::new());
    }
    let mut desktop = Desktop::load(&world.cx)?;
    let Some(sources) = ibus_sources(&mut desktop, Session::Sway)? else {
        return Ok(Vec::new());
    };
    let resources = sway_resources(world);
    let setting = resources.lookup(IBUS_RESOURCE.as_bytes());
    if setting.is_some_and(|r| opt_in_enabled(&r.definition.value)) {
        return Ok(Vec::new());
    }
    let availability = EngineAvailability::read(world)?;
    if !sources
        .engines
        .iter()
        .any(|engine| availability.problem(engine).is_none())
    {
        return Ok(Vec::new());
    }
    let evidence = setting.map_or_else(
        || sources.evidence(),
        |r| {
            let def = &r.definition;
            at(&def.path, Some(def.line)).with_note(format!(
                "{IBUS_RESOURCE}: {}",
                String::from_utf8_lossy(&def.value)
            ))
        },
    );
    Ok(vec![finding(
        IbusOptIn::ID,
        Severity::Warning,
        SWAY,
        format!(
            "With {IBUS_RESOURCE} off, an IBus source changes the sway layout but does not convert text."
        ),
        vec![evidence],
        FixClass::ReportOnly,
        format!("Set {IBUS_RESOURCE} to true to opt in to IBus in sway."),
    )])
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Framework {
    Ibus,
    Fcitx,
}

fn starts(words: &[String]) -> Option<Framework> {
    let (program, args) = words.split_first()?;
    match wm::base_name(program) {
        "ibus-daemon" => Some(Framework::Ibus),
        "ibus" if matches!(args.first().map(String::as_str), Some("start" | "restart")) => {
            Some(Framework::Ibus)
        }
        "fcitx" | "fcitx5" | "fcitx-autostart" | "fcitx5-autostart" => Some(Framework::Fcitx),
        _ => None,
    }
}

/// The commands of a binding, each without its leading criteria, cut the
/// way the package checks and INPUT-004 cut them.
fn command_pieces(command: &str) -> impl Iterator<Item = &str> {
    split_commands(command)
        .into_iter()
        .filter_map(|part| drop_criteria(part.trim()))
}

fn binding_execs(command: &str) -> impl Iterator<Item = &str> {
    command_pieces(command).filter_map(|part| {
        let (name, rest) = part.split_once(char::is_whitespace)?;
        matches!(name, "exec" | "exec_always").then_some(rest.trim_start())
    })
}

struct StartChecks<'a> {
    fs: &'a RootFs,
    session: Session,
    ibus_conflicts: bool,
    sources: Option<Sources>,
}

impl StartChecks<'_> {
    fn check(
        &self,
        command: &str,
        evidence: Evidence,
        search: Option<&[String]>,
    ) -> Result<Option<Finding>, CheckError> {
        let words = wm::program_words(command);
        let framework = starts(&words);
        let message = match framework {
            Some(Framework::Ibus) if self.ibus_conflicts => {
                if self.session == Session::Sway {
                    "Starting IBus by hand with the opt-in off breaks dead keys for XWayland clients."
                } else {
                    "This IBus start competes for the bus name with the session daemon."
                }
            }
            Some(Framework::Fcitx) if self.sources.is_some() => {
                "This fcitx launch can answer applications that should use the selected IBus engines."
            }
            _ => return Ok(None),
        };
        if !matches!(
            programs::resolve(self.fs, &words[0], search)?,
            programs::Resolution::Found(_)
        ) {
            return Ok(None);
        }
        let mut evidence = vec![evidence];
        if let (Some(Framework::Fcitx), Some(sources)) = (framework, &self.sources) {
            evidence.push(sources.evidence());
        }
        Ok(Some(finding(
            InputMethodStart::ID,
            Severity::Warning,
            &[self.session],
            message.into(),
            evidence,
            FixClass::ReportOnly,
            "Remove this launch from the configuration, or choose a single input method.",
        )))
    }
}

/// KBD-009.
pub(super) fn manual_starts(world: &World) -> Result<Vec<Finding>, CheckError> {
    let mut desktop = Desktop::load(&world.cx)?;
    let fs = &world.inputs.fs;
    let configs = wm::World::read(fs, world.inputs.home.as_deref());
    let mut out = Vec::new();
    for model in &world.models {
        let session = model.spec.session;
        let ibus_conflicts = match session {
            Session::I3 => {
                marker(fs, FLASHBACK, FLASHBACK_SPAWNS)? == Some(true) || ibus_unit(world)?.starts()
            }
            Session::Sway => sway_resources(world)
                .lookup(IBUS_RESOURCE.as_bytes())
                .is_none_or(|r| !opt_in_enabled(&r.definition.value)),
            Session::Gnome => continue,
        };
        let checks = StartChecks {
            fs,
            session,
            ibus_conflicts,
            sources: ibus_sources(&mut desktop, session)?,
        };
        let config = configs.config(fs, session);
        let wm_path = model.wm_path();
        for exec in &config.execs {
            out.extend(checks.check(
                &exec.command,
                at(&exec.origin.path, Some(exec.origin.line)),
                wm_path.as_deref(),
            )?);
        }
        let mut binding_lines = HashSet::new();
        for binding in &config.bindings {
            for command in binding_execs(&binding.command) {
                if binding_lines.contains(&binding.origin) {
                    break;
                }
                if let Some(found) = checks.check(
                    command,
                    at(&binding.origin.path, Some(binding.origin.line)),
                    wm_path.as_deref(),
                )? {
                    binding_lines.insert(&binding.origin);
                    out.push(found);
                }
            }
        }
        let session_path = model.session_path();
        for item in autostart::evaluate(&world.inputs, model)? {
            let winner = if item.started() { item.winner } else { None };
            if let Some((exec, path)) = winner.and_then(|entry| {
                let exec = entry.keys.string("Exec")?;
                Some((exec, entry.path))
            }) {
                out.extend(checks.check(&exec, Evidence::file(path), session_path.as_deref())?);
            }
        }
        if let (Session::I3, Some(sources)) = (session, &checks.sources) {
            if let Some((path, line, framework)) =
                im_config_selection(&world.inputs)?.filter(|(_, _, framework)| {
                    matches!(framework.as_str(), "fcitx" | "fcitx5")
                        && world.inputs.is_installed(framework)
                })
            {
                out.push(finding(
                    InputMethodStart::ID,
                    Severity::Warning,
                    I3,
                    format!("im-config selects {framework} for X11 while Settings lists IBus engines."),
                    vec![at(&path, Some(line)), sources.evidence()],
                    FixClass::ReportOnly,
                    "Select a framework in im-config that agrees with the configured input sources.",
                ));
            }
        }
    }
    Ok(out)
}

fn switches(command: &str, direction: &str) -> bool {
    command_pieces(command).any(|piece| {
        let words = split_args(piece);
        matches!(words.as_slice(), [input, _, option, value]
            if input.eq_ignore_ascii_case("input")
            && option == "xkb_switch_layout" && value.trim_matches(['\'', '"']) == direction)
    })
}

fn disjoint_keys(x11: &[Accel], sway: impl Iterator<Item = Accel>) -> bool {
    let mut sway = sway.peekable();
    !x11.is_empty() && sway.peek().is_some() && !sway.any(|key| x11.contains(&key))
}

/// KBD-010.
pub(super) fn layout_switch_keys(world: &World) -> Result<Vec<Finding>, CheckError> {
    if !model_exists(world, Session::Sway)
        || !world.inputs.is_installed("regolith-session-flashback")
        || marker(&world.inputs.fs, INPUTD, INPUTD_KEYS)? == Some(true)
    {
        return Ok(Vec::new());
    }
    let mut desktop = Desktop::load(&world.cx)?;
    if !keyboard::flashback_input_sources(&mut desktop)? {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for (direction, key) in [
        ("next", "switch-input-source"),
        ("prev", "switch-input-source-backward"),
    ] {
        let Some(x11) = keyboard::gnome_value(&mut desktop, Session::I3, WM_KEYBINDINGS, key)?
        else {
            continue;
        };
        let keys: Vec<_> = accels(&x11.value, false)
            .into_iter()
            .map(|(_, key)| key)
            .collect();
        let config = desktop.wm(Session::Sway)?;
        let mut bindings: Vec<_> = config
            .bindings
            .iter()
            .chain(&config.codes)
            .filter(|binding| switches(&binding.command, direction))
            .collect();
        if !disjoint_keys(
            &keys,
            bindings.iter().filter_map(|binding| binding_accel(binding)),
        ) {
            continue;
        }
        bindings.sort_by_key(|binding| binding.order);
        let mut evidence: Vec<_> = bindings
            .into_iter()
            .map(|binding| {
                at(&binding.place.path, Some(binding.place.line)).with_note(binding.combo.clone())
            })
            .collect();
        evidence.push(origin_evidence(
            &x11.origin,
            note(WM_KEYBINDINGS, key, &x11.value),
        ));
        out.push(finding(
            LayoutSwitchKeys::ID,
            Severity::Info,
            SWAY,
            format!("The X11 and sway keys for switching to the {direction} layout differ."),
            evidence,
            FixClass::ReportOnly,
            "Choose matching layout switch keys in Settings and the sway configuration.",
        ));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use doctor_core::testutil::TempTree;

    use super::*;
    use crate::session::fixture::{package, regolith, run};

    #[test]
    fn opt_in_only_accepts_true() {
        for value in [b"true".as_slice(), b" TRUE\t", b"TrUe"] {
            assert!(opt_in_enabled(value));
        }
        for value in [b"1".as_slice(), b"yes", b"on", b"false", b"", b"\"true\""] {
            assert!(!opt_in_enabled(value));
        }
    }

    #[test]
    fn plain_xkb_sources_do_not_need_an_ibus_daemon_or_engine() {
        let tree = regolith(
            &[
                package("ibus", "1.5.34-1"),
                package("regolith-inputd", "0.6.1-1"),
            ]
            .concat(),
        );
        tree.file(
            "/usr/share/gnome-session/sessions/regolith-x11.session",
            "[GNOME Session]\nRequiredComponents=gnome-flashback;i3;\n",
        )
        .file(FLASHBACK, "")
        .file(INPUTD, IBUS_RESOURCE)
        .file("/usr/share/glib-2.0/schemas/gschemas.compiled", "")
        .file(
            "/usr/share/glib-2.0/schemas/input-sources.gschema.xml",
            "<schemalist>
  <schema id='org.gnome.gnome-flashback' path='/org/gnome/gnome-flashback/'>
    <key name='input-sources' type='b'><default>true</default></key>
  </schema>
  <schema id='org.gnome.desktop.input-sources' path='/org/gnome/desktop/input-sources/'>
    <key name='sources' type='a(ss)'><default>[('xkb', 'us')]</default></key>
  </schema>
</schemalist>",
        );
        assert!(run(&IbusSource, &tree).is_empty());
        assert!(run(&IbusDaemon, &tree).is_empty());
        assert!(run(&IbusOptIn, &tree).is_empty());
    }

    #[test]
    fn the_daemon_unit_is_ignored_when_flashback_is_not_in_the_session() {
        let tree = regolith(&package("ibus", "1.5.34-1"));
        tree.file(
            "/usr/share/gnome-session/sessions/regolith-x11.session",
            "[GNOME Session]\nRequiredComponents=regolith-x11;\n",
        )
        .file(FLASHBACK, "")
        .file("/usr/share/glib-2.0/schemas/gschemas.compiled", "")
        .file(
            "/usr/share/glib-2.0/schemas/input-sources.gschema.xml",
            "<schemalist>
  <schema id='org.gnome.gnome-flashback' path='/org/gnome/gnome-flashback/'>
    <key name='input-sources' type='b'><default>true</default></key>
  </schema>
  <schema id='org.gnome.desktop.input-sources' path='/org/gnome/desktop/input-sources/'>
    <key name='sources' type='a(ss)'><default>[('ibus', 'hangul')]</default></key>
  </schema>
</schemalist>",
        );
        assert!(run(&IbusDaemon, &tree).is_empty());

        tree.file(
            "/usr/share/gnome-session/sessions/regolith-x11.session",
            "[GNOME Session]\nRequiredComponents=gnome-flashback;regolith-x11;\n",
        );
        let found = run(&IbusDaemon, &tree);
        assert_eq!(found.len(), 1);
        assert!(found[0].message.contains("the daemon unit is missing"));
    }

    #[test]
    fn component_lists_can_name_engines_or_delegate_to_a_command() {
        let tree = TempTree::new();
        let fs = RootFs::new(tree.root()).unwrap();
        tree.file(
            "/usr/share/ibus/component/engine.xml",
            "<component><engines><engine><name>hangul</name></engine></engines></component>",
        );
        let static_list = keyboard::ibus_components(&fs).unwrap();
        assert!(static_list.might_provide("hangul"));
        assert!(!static_list.might_provide("mozc"));
        tree.file(
            "/usr/share/ibus/component/dynamic.xml",
            "<component><engines exec='helper --list'/></component>",
        );
        let dynamic = keyboard::ibus_components(&fs).unwrap();
        assert!(dynamic.might_provide("mozc"));
        assert!(dynamic.might_provide("hangul"));
    }

    #[test]
    fn start_matchers_use_the_program_and_first_argument() {
        let classify = |command| starts(&wm::program_words(command));
        for command in [
            "ibus-daemon -d",
            "ibus start",
            "ibus restart",
            "env LANG=C /usr/bin/ibus start",
        ] {
            assert!(classify(command) == Some(Framework::Ibus));
        }
        for command in [
            "fcitx",
            "/usr/bin/fcitx5",
            "fcitx-autostart",
            "fcitx5-autostart",
        ] {
            assert!(classify(command) == Some(Framework::Fcitx));
        }
        for command in [
            "ibus",
            "ibus list-engine",
            "ibus engine start",
            "ibus-wrapper",
            "fcitx5-configtool",
        ] {
            assert!(classify(command).is_none());
        }
    }

    #[test]
    fn compare_each_layout_direction_with_gnome_accelerators() {
        let both =
            "nop one; input * xkb_switch_layout next, input type:keyboard xkb_switch_layout prev";
        assert!(switches(both, "next"));
        assert!(switches(both, "prev"));
        assert!(!switches(
            "exec echo input '*' xkb_switch_layout next",
            "next"
        ));
        assert!(!switches("input * xkb_switch_layout 1", "prev"));
        let x11 = Accel::parse("<Alt><Super>BackSpace").unwrap();
        let sway = Accel::parse("<Mod1><Mod4>BackSpace").unwrap();
        let other = Accel::parse("<Control>space").unwrap();
        assert!(!disjoint_keys(&[x11], [other, sway].into_iter()));
        assert!(disjoint_keys(&[x11], [other].into_iter()));
        assert!(!disjoint_keys(&[x11], [].into_iter()));
        assert!(!disjoint_keys(&[], [sway].into_iter()));
    }
}
