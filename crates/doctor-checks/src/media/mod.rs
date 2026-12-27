//! Offline checks for mounting removable media and deciding what opens it.

mod extra;
mod handlers;
mod mount;
mod parity;

use doctor_core::gsettings::{self, Origin, Resolved, Settings};
use doctor_core::gvariant::Value;
use doctor_core::registry::{CheckRun, Judged};
use doctor_core::session::{Inputs, SessionModel, Spec};
use doctor_core::wm;
use doctor_core::{
    Area, Check, CheckError, CheckId, CheckInfo, Context, Evidence, Finding, FixClass, Session,
    Severity,
};

use crate::power::{self, setting_evidence};
use crate::session::input_methods::markers;

const BOTH: &[Session] = &[Session::I3, Session::Sway];
const SCHEMA: &str = "org.gnome.desktop.media-handling";
const POWERD: &str = "/usr/bin/regolith-powerd";
const AUTOMOUNT_MARKER: &[u8] = b"removable media won't be mounted";
const ASK_MARKER: &[u8] = b"You have just inserted a medium with";
const MANAGER: &str = "automount-manager";
const AUTOMOUNT: &str = "automount";
const OPEN: &str = "automount-open";
const NEVER: &str = "autorun-never";
const START_APP: &str = "autorun-x-content-start-app";
const IGNORE: &str = "autorun-x-content-ignore";
const OPEN_FOLDER: &str = "autorun-x-content-open-folder";

type Inspect = fn(&Facts, Option<Session>) -> Result<Vec<Finding>, CheckError>;

struct Media {
    id: CheckId,
    title: &'static str,
    inspect: Inspect,
}

pub fn checks() -> Vec<Box<dyn Check>> {
    [
        (1, "Removable media do not mount", mount::check as Inspect),
        (
            2,
            "Removable Media choices sway ignores",
            parity::check as Inspect,
        ),
        (3, "A second automounter starts", extra::check as Inspect),
        (
            4,
            "Missing or different removable media handlers",
            handlers::check as Inspect,
        ),
    ]
    .into_iter()
    .map(|(number, title, inspect)| -> Box<dyn Check> {
        Box::new(Media {
            id: CheckId::new(Area::Media, number),
            title,
            inspect,
        })
    })
    .collect()
}

impl Check for Media {
    fn info(&self) -> CheckInfo {
        CheckInfo {
            id: self.id,
            title: self.title,
            sessions: BOTH,
            fix_class: FixClass::ReportOnly,
        }
    }

    fn run(&self, cx: &Context) -> Result<Vec<Finding>, CheckError> {
        Ok(self.judge_in(cx, &mut CheckRun::default())?.findings)
    }

    fn judge_in(&self, cx: &Context, run: &mut CheckRun) -> Result<Judged, CheckError> {
        let selected = run.session();
        let facts = run.model(|| Facts::gather(cx))?;
        Ok(Judged {
            findings: match facts {
                Some(facts) => (self.inspect)(facts, selected)?,
                None => Vec::new(),
            },
            unjudged: Vec::new(),
        })
    }
}

struct Key {
    effective: Resolved,
    default: Value,
}

impl Key {
    fn read(settings: &Settings, schema_id: &str, name: &str, desktops: &[String]) -> Option<Self> {
        let (schema, key) = settings.key(schema_id, name)?;
        Some(Self {
            effective: settings.resolve(schema, schema.path.as_deref()?, key, desktops),
            default: key.default.clone(),
        })
    }

    fn changed(&self) -> bool {
        self.effective.value != self.default
    }

    fn strings(value: &Value) -> impl Iterator<Item = &str> {
        match value {
            Value::Array(_, values) => values.as_slice(),
            _ => &[],
        }
        .iter()
        .filter_map(|value| match value {
            Value::String(value) => Some(value.as_str()),
            _ => None,
        })
    }
}

struct Preferences {
    automount: bool,
    open: Option<Key>,
    never: Option<Key>,
    start: Option<Key>,
    ignore: Option<Key>,
    folder: Option<Key>,
}

impl Preferences {
    fn read(settings: &Settings, desktops: &[String]) -> Self {
        let key = |name| Key::read(settings, SCHEMA, name, desktops);
        Self {
            automount: is_true(key(AUTOMOUNT).as_ref()),
            open: key(OPEN),
            never: key(NEVER),
            start: key(START_APP),
            ignore: key(IGNORE),
            folder: key(OPEN_FOLDER),
        }
    }
}

fn is_true(key: Option<&Key>) -> bool {
    key.is_none_or(|key| key.effective.value == Value::Bool(true))
}

fn values(key: Option<&Key>) -> impl Iterator<Item = &str> {
    key.into_iter()
        .flat_map(|key| Key::strings(&key.effective.value))
}

struct MediaSession {
    model: SessionModel,
    preferences: Preferences,
    warning: Option<mount::Problem>,
}

struct Facts {
    inputs: Inputs,
    configs: wm::World,
    sessions: Vec<MediaSession>,
    automount_capable: bool,
    ask_capable: bool,
    powerd_installed: bool,
}

impl Facts {
    fn gather(cx: &Context) -> Result<Option<Self>, CheckError> {
        let inputs = Inputs::read(cx)?;
        let configs = wm::World::from_packages(&cx.fs, inputs.home.as_deref(), &inputs.packages);
        if configs.installed.is_empty() {
            return Ok(None);
        }
        let settings = Settings::load(&cx.fs, inputs.home.as_deref())?;
        let has_schema = settings.schema(SCHEMA).is_some();
        if !has_schema && !inputs.is_installed("gsettings-desktop-schemas") {
            return Ok(None);
        }
        let [automount_capable, ask_capable] = if configs.is_installed(Session::Sway) {
            markers(&cx.fs, POWERD, [AUTOMOUNT_MARKER, ASK_MARKER])?.unwrap_or_default()
        } else {
            [false; 2]
        };
        let powerd_installed = inputs.is_installed("regolith-powerd");
        let udisks = mount::udisks_problem(&inputs)?;
        let mut sessions = Vec::new();
        for info in gsettings::sessions(&cx.fs)?
            .into_iter()
            .filter(|info| configs.is_installed(info.session))
        {
            let Some(spec) = Spec::of(info.session) else {
                continue;
            };
            let model = SessionModel::build(&inputs, spec)?;
            let preferences = Preferences::read(&settings, &info.desktops);
            let warning = if !preferences.automount {
                None
            } else {
                let specific = match info.session {
                    Session::I3 => {
                        let component = power::flashback_component(&inputs, &info)?;
                        let manager =
                            Key::read(&settings, power::FLASHBACK, MANAGER, &info.desktops);
                        mount::flashback_problem(component, manager.as_ref())
                    }
                    Session::Sway => mount::sway_problem(
                        power::powerd_problem(&inputs)?,
                        automount_capable,
                        has_schema,
                        cx.fs.exists(mount::MONITOR)?,
                    ),
                    _ => None,
                };
                specific.or_else(|| udisks.clone())
            };
            sessions.push(MediaSession {
                model,
                preferences,
                warning,
            });
        }
        Ok(Some(Self {
            inputs,
            configs,
            sessions,
            automount_capable,
            ask_capable,
            powerd_installed,
        }))
    }

    fn selected(&self, selection: Option<Session>) -> impl Iterator<Item = &MediaSession> {
        self.sessions.iter().filter(move |session| {
            selection.is_none_or(|wanted| wanted == session.model.spec.session)
        })
    }

    fn scopes(&self) -> Vec<Session> {
        self.sessions
            .iter()
            .map(|session| session.model.spec.session)
            .collect()
    }
}

fn note(text: impl Into<String>) -> Evidence {
    Evidence::default().with_note(text)
}

fn finding(
    number: u16,
    kind: &str,
    severity: Severity,
    sessions: &[Session],
    message: impl Into<String>,
    evidence: impl IntoIterator<Item = Evidence>,
) -> Finding {
    let initial = Finding::new(CheckId::new(Area::Media, number), severity, message)
        .with_sessions(sessions)
        .with_evidence(note(kind));
    let names = crate::session::names(sessions);
    evidence
        .into_iter()
        .fold(initial, Finding::with_evidence)
        .with_evidence(note(format!("Session: {names}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::fixture::{regolith, run};
    use doctor_core::gvariant::Type;

    #[test]
    fn standalone_checks_use_the_unfiltered_session_scope() {
        let tree = regolith(
            "Package: gsettings-desktop-schemas\nStatus: install ok installed\nVersion: 1\n",
        );
        let mount = &checks()[0];
        let findings = run(mount.as_ref(), &tree);
        assert_eq!(findings.len(), 2);
        assert_eq!(findings[0].sessions, [Session::I3]);
        assert_eq!(findings[1].sessions, [Session::Sway]);
        assert_eq!(findings[0].evidence[0].note.as_deref(), Some(MANAGER));
        assert_eq!(
            findings[1].evidence[0].note.as_deref(),
            Some("powerd-not-started")
        );
    }

    #[test]
    fn only_string_arrays_supply_content_types() {
        assert_eq!(Key::strings(&Value::Bool(true)).next(), None);
        let flags = Value::Array(Type::parse("b").unwrap(), vec![Value::Bool(true)]);
        assert_eq!(Key::strings(&flags).next(), None);
    }
}
