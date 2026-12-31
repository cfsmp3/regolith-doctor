//! Where keyboard changes come from and which session keeps them.

pub(crate) mod launches;
pub(crate) mod localed;
mod user_xkb;

use std::collections::BTreeSet;

use doctor_core::fix::Proposal;
use doctor_core::gsettings::{Origin, Resolved, Settings};
use doctor_core::gvariant::{Type, Value};
use doctor_core::registry::CheckRun;
use doctor_core::wm::xwayland::{Mode, Xwayland};
use doctor_core::{
    Area, Check, CheckError, CheckId, CheckInfo, Context, Evidence, Finding, FixClass, Judged,
    Session, Severity,
};

use crate::desktop::{Desktop, at, finding};
use crate::input::{builtin_sway, gate};
use crate::settings::{fix_summary, note, origin_evidence};
use crate::wm_view::{InputSetting, WmConfig};

use super::{
    INPUT_SOURCES, SESSIONS, Source, flashback_input_sources, gnome_sources, gnome_value, sway_own,
};

const SWAY: &[Session] = &[Session::Sway];
const I3: &[Session] = &[Session::I3];
const OPTIONS: &str = "xkb-options";

#[derive(Clone, Copy, PartialEq, Eq)]
enum RemapCheck {
    Mirror = 11,
    Localed,
    Xmodmap,
    X11Tools,
    UserXkb,
}

pub(crate) fn checks() -> Vec<Box<dyn Check>> {
    use RemapCheck::*;
    [Mirror, Localed, Xmodmap, X11Tools, UserXkb]
        .into_iter()
        .map(|check| Box::new(check) as Box<dyn Check>)
        .collect()
}

pub(crate) fn reports_x11_gesture_program(
    command: &str,
    cx: &Context,
    run: &mut CheckRun,
) -> Result<bool, CheckError> {
    let programs = launches::x11_tools(command);
    if programs.is_empty() {
        return Ok(false);
    }
    let model = run.model(|| Model::read(cx))?;
    Ok(launches::x11_tool_launches(model, cx)?.any(|(_, tools)| !programs.is_disjoint(&tools)))
}

impl RemapCheck {
    fn id(self) -> CheckId {
        CheckId::new(Area::Kbd, self as u16)
    }

    fn evaluate(self, cx: &Context, run: &mut CheckRun) -> Result<Vec<Proposal>, CheckError> {
        let model = run.model(|| Model::read(cx))?;
        match self {
            Self::Mirror => mirror_options(model),
            Self::Localed => localed::evaluate(model, cx),
            Self::Xmodmap => launches::xmodmap(model, cx),
            Self::X11Tools => launches::tools(model, cx),
            Self::UserXkb => user_xkb::evaluate(model, cx),
        }
    }

    fn report(
        self,
        severity: Severity,
        sessions: &[Session],
        message: String,
        evidence: Vec<Evidence>,
        advice: &str,
    ) -> Proposal {
        Proposal::manual(finding(
            self.id(),
            severity,
            FixClass::ReportOnly,
            sessions,
            message,
            evidence,
            advice,
        ))
    }
}

impl Check for RemapCheck {
    fn info(&self) -> CheckInfo {
        let (title, sessions, fix_class) = match self {
            Self::Mirror => (
                "Sway keyboard options are replaced by inputd",
                SWAY,
                FixClass::Guided,
            ),
            Self::Localed => (
                "Keyboard option sources disagree",
                SESSIONS,
                FixClass::ReportOnly,
            ),
            Self::Xmodmap => (
                "xmodmap remaps do not survive the session",
                SESSIONS,
                FixClass::ReportOnly,
            ),
            Self::X11Tools => (
                "X11 key tools in the sway session",
                SWAY,
                FixClass::ReportOnly,
            ),
            Self::UserXkb => (
                "User XKB data does not reach every session",
                SESSIONS,
                FixClass::ReportOnly,
            ),
        };
        CheckInfo {
            id: self.id(),
            title,
            sessions,
            fix_class,
        }
    }

    fn run(&self, cx: &Context) -> Result<Vec<Finding>, CheckError> {
        Ok(self.judge(cx)?.findings)
    }

    fn judge(&self, cx: &Context) -> Result<Judged, CheckError> {
        self.judge_in(cx, &mut CheckRun::default())
    }

    fn judge_in(&self, cx: &Context, run: &mut CheckRun) -> Result<Judged, CheckError> {
        let findings = self
            .evaluate(cx, run)?
            .into_iter()
            .map(|p| p.finding)
            .collect();
        let unjudged = if *self == Self::Mirror {
            run.model(|| Model::read(cx))?.builtin.clone()
        } else {
            Vec::new()
        };
        Ok(Judged { findings, unjudged })
    }

    fn fixes(&self, cx: &Context) -> Result<Vec<Proposal>, CheckError> {
        self.fixes_in(cx, &mut CheckRun::default())
    }

    fn fixes_in(&self, cx: &Context, run: &mut CheckRun) -> Result<Vec<Proposal>, CheckError> {
        self.evaluate(cx, run)
    }

    fn has_commands(&self) -> bool {
        *self == Self::Mirror
    }
}

#[derive(Default)]
struct GnomeKeys {
    options: Option<Resolved>,
    sources: Option<(Resolved, Vec<Source>)>,
}

impl GnomeKeys {
    fn read(desktop: &mut Desktop<'_>, session: Session) -> Result<Self, CheckError> {
        if !desktop.installed(session) {
            return Ok(Self::default());
        }
        Ok(Self {
            options: gnome_value(desktop, session, INPUT_SOURCES, OPTIONS)?,
            sources: gnome_sources(desktop, session)?,
        })
    }

    fn option_set(&self) -> OptionSet {
        OptionSet::new(
            self.options
                .as_ref()
                .and_then(|value| value.value.as_strs())
                .unwrap_or_default(),
        )
    }
}

// Hold independent read failures until a check needs that part of the model.
type Read<T> = Result<T, String>;

fn read<T>(value: Result<T, CheckError>) -> Read<T> {
    value.map_err(|error| error.to_string())
}

fn checked<T>(value: &Read<T>) -> Result<&T, CheckError> {
    value
        .as_ref()
        .map_err(|error| CheckError::Other(error.clone()))
}

struct Model {
    home: Option<String>,
    installed: Vec<Session>,
    builtin: Vec<(Session, &'static str)>,
    settings: Read<Settings>,
    flashback: Read<bool>,
    mirrors: Read<bool>,
    gnome: [Read<GnomeKeys>; 2],
    sway: WmConfig,
    xwayland: bool,
    commands: [Vec<launches::Launch>; 2],
    autostart: Option<[Vec<launches::Launch>; 2]>,
    login: Option<launches::Login>,
}

impl Model {
    fn read(cx: &Context) -> Result<Self, CheckError> {
        let mut desktop = Desktop::load(cx)?;
        let installed: Vec<_> = SESSIONS
            .iter()
            .copied()
            .filter(|&s| desktop.installed(s))
            .collect();
        let builtin = builtin_sway(&desktop);
        let mut home = desktop.home.clone();
        if let Some(path) = &home {
            if cx.fs.kind(path)? != doctor_core::FileKind::Dir {
                home = None;
                desktop.home = None;
            }
        }
        let flashback = if desktop.installed(Session::I3)
            && desktop
                .session(Session::I3)
                .is_some_and(|s| s.requires("gnome-flashback"))
        {
            read(flashback_input_sources(&mut desktop))
        } else {
            Ok(false)
        };
        let mirrors = if desktop.installed(Session::Sway) {
            read(gate::sway(&desktop).map(|gate| matches!(gate, gate::SwayMirror::Active)))
        } else {
            Ok(false)
        };
        let gnome = [Session::I3, Session::Sway].map(|s| read(GnomeKeys::read(&mut desktop, s)));
        let settings = read(desktop.settings().cloned());
        let i3 = desktop
            .installed(Session::I3)
            .then(|| desktop.wm_config(Session::I3));
        let sway = desktop
            .installed(Session::Sway)
            .then(|| desktop.wm_config(Session::Sway));
        let xwayland = sway
            .as_ref()
            .is_some_and(|config| Xwayland::read(config).mode != Mode::Disabled);
        let commands = [i3.as_ref(), sway.as_ref()].map(|config| {
            config.map_or_else(Vec::new, |config| launches::wm(config, home.as_deref()))
        });
        Ok(Self {
            home,
            installed,
            builtin,
            settings,
            flashback,
            mirrors,
            gnome,
            sway: sway.as_ref().map(WmConfig::new).unwrap_or_default(),
            xwayland,
            commands,
            autostart: None,
            login: None,
        })
    }

    fn gnome(&self, session: Session) -> Result<&GnomeKeys, CheckError> {
        checked(&self.gnome[usize::from(session == Session::Sway)])
    }

    fn keyboard_lines<'a>(&'a self, key: &'a str) -> impl Iterator<Item = &'a InputSetting> {
        self.sway.inputs.iter().filter(move |input| {
            input.key == key
                && input.place.user
                && in_home(self.home.as_deref(), &input.place.path)
                && (input.identifier == "type:keyboard" || !input.identifier.starts_with("type:"))
        })
    }
}

fn in_home(home: Option<&str>, path: &str) -> bool {
    home.and_then(|home| path.strip_prefix(home))
        .is_some_and(|rest| rest.starts_with('/'))
}

#[derive(Default)]
struct OptionSet(Vec<String>);

impl OptionSet {
    fn new(values: impl IntoIterator<Item = impl AsRef<str>>) -> Self {
        let mut seen = BTreeSet::new();
        Self(
            values
                .into_iter()
                .filter_map(|value| {
                    let value = value.as_ref().trim();
                    (!value.is_empty() && seen.insert(value.to_owned())).then(|| value.to_owned())
                })
                .collect(),
        )
    }

    fn split(value: &str) -> Self {
        Self::new(value.split(','))
    }

    fn lost_against(&self, other: &Self) -> Vec<String> {
        self.0
            .iter()
            .filter(|entry| !other.0.contains(entry))
            .cloned()
            .collect()
    }

    fn matches(&self, other: &Self) -> bool {
        self.0.len() == other.0.len() && self.0.iter().all(|entry| other.0.contains(entry))
    }

    fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

fn gnome_evidence(key: &str, resolved: &Resolved) -> Evidence {
    let layer = match resolved.origin {
        Origin::User { .. } => "user database",
        Origin::Database { .. } => "system database",
        Origin::Override { .. } => "schema override",
        Origin::Default { .. } => "schema default",
    };
    origin_evidence(
        &resolved.origin,
        format!("{layer}: {}", note(INPUT_SOURCES, key, &resolved.value)),
    )
}

fn input_evidence(line: &InputSetting) -> Evidence {
    at(
        &line.place.path,
        Some(line.place.line),
        format!("input {} {} {}", line.identifier, line.key, line.value),
    )
}

fn mirror_options(model: &Model) -> Result<Vec<Proposal>, CheckError> {
    let mut out = Vec::new();
    if !model.builtin.is_empty()
        || model.keyboard_lines("xkb_options").next().is_none()
        || !*checked(&model.mirrors)?
    {
        return Ok(out);
    }
    let keys = model.gnome(Session::Sway)?;
    let gnome = keys.option_set();
    for line in model.keyboard_lines("xkb_options") {
        let lost = OptionSet::split(&line.value).lost_against(&gnome);
        if lost.is_empty() {
            continue;
        }
        let mut evidence = vec![input_evidence(line)];
        if let Some(value) = &keys.options {
            evidence.push(gnome_evidence(OPTIONS, value));
        }
        if gnome.is_empty() {
            out.push(RemapCheck::Mirror.report(
                Severity::Info,
                SWAY,
                format!(
                    "An empty GNOME update can clear the options for {}",
                    line.identifier
                ),
                evidence,
                "Keep keyboard options in one place.",
            ));
            continue;
        }
        let entries = keys
            .options
            .as_ref()
            .and_then(|r| r.value.as_strs())
            .unwrap_or_default();
        let value = Value::Array(
            Type::parse("as").expect("valid string array type"),
            entries
                .into_iter()
                .map(str::to_owned)
                .chain(lost.iter().cloned())
                .map(Value::String)
                .collect(),
        );
        let repair = super::sources::guided_setting(
            checked(&model.settings)?,
            keys.options.as_ref(),
            OPTIONS,
            &value,
        );
        out.push(Proposal {
            finding: finding(
                RemapCheck::Mirror.id(),
                Severity::Warning,
                FixClass::Guided,
                SWAY,
                format!(
                    "Sway input {} loses these options to GNOME: {}",
                    line.identifier,
                    lost.join(", ")
                ),
                evidence,
                fix_summary(&repair, "Move the lost options into GNOME.").to_owned(),
            ),
            repair,
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use doctor_core::RootFs;
    use doctor_core::fix::Repair;
    use doctor_core::testutil::TempTree;

    #[test]
    fn lost_options_keep_their_first_occurrence_order() {
        let first = OptionSet::split(" amber, cobalt, ,amber,jade ");
        assert!(first.matches(&OptionSet::split("jade,amber,cobalt")));
        assert_eq!(
            first.lost_against(&OptionSet::split("cobalt,indigo")),
            ["amber", "jade"]
        );
    }

    #[test]
    fn guided_options_require_a_key_and_a_fixed_schema_path() {
        let tree = TempTree::new();
        let fs = RootFs::new(tree.root()).unwrap();
        let value = Value::Array(Type::parse("as").unwrap(), Vec::new());
        let propose = || {
            let settings = Settings::load(&fs, None).unwrap();
            super::super::sources::guided_setting(&settings, None, OPTIONS, &value)
        };
        assert_eq!(propose(), Repair::None);
        tree.file("/usr/share/glib-2.0/schemas/gschemas.compiled", "")
            .file(
                "/usr/share/glib-2.0/schemas/input-sources.gschema.xml",
                "<schemalist><schema id='org.gnome.desktop.input-sources'>
                   <key name='xkb-options' type='as'><default>[]</default></key>
                 </schema></schemalist>",
            );
        let settings = Settings::load(&fs, None).unwrap();
        assert!(
            settings
                .key(INPUT_SOURCES, OPTIONS)
                .unwrap()
                .0
                .path
                .is_none()
        );
        assert_eq!(propose(), Repair::None);
    }

    #[test]
    fn the_check_and_fix_entry_points_agree_on_an_unused_inputd() {
        let tree = TempTree::new();
        let mut cx = Context::new(RootFs::new(tree.root()).unwrap());
        assert!(RemapCheck::Localed.run(&cx).unwrap().is_empty());

        tree.file(
            "/usr/share/wayland-sessions/regolith-wayland.desktop",
            "[Desktop Entry]\nDesktopNames=Regolith-Wayland;GNOME;sway\n",
        )
        .file(
            "/home/user/.config/regolith3/sway/config",
            "input type:keyboard xkb_options grp:sclk_toggle\n",
        );
        cx.home = Some("/home/user".into());
        let check = RemapCheck::Mirror;
        assert!(check.run(&cx).unwrap().is_empty());
        let result = check.judge(&cx).unwrap();
        assert!(result.findings.is_empty() && result.unjudged.is_empty());
        assert!(check.fixes(&cx).unwrap().is_empty());
    }
}
