//! The probes' answers in the shapes the checks and the `live` command
//! share, one shape for both window managers.
//!
//! Each reader gives `None` when its probe did not answer `ok`, or
//! answered something of another shape: the facts are then unknown.

use serde::{Deserialize, Serialize, Serializer};
use serde_json::Value;

use super::{
    BUS_NOTIFICATIONS, BUS_PORTAL, JOURNAL, Probes, SYSTEMD_UNITS, TRAWL_RESOURCES, WM_BAR_IDS,
    WM_BARS, WM_CONFIG, WM_OUTPUTS, WM_VERSION, WM_WORKSPACES, X11_RESOURCES, X11_SCREEN, journal,
};
use crate::finding::Session;

pub use super::x11::{Monitor, Screen};

fn from<T: for<'de> Deserialize<'de>>(probes: &Probes, name: &str) -> Option<T> {
    serde_json::from_value(probes.data(name)?.clone()).ok()
}

/// The window manager's version reply.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct Version {
    /// Major version.
    #[serde(default)]
    pub major: Option<i64>,
    /// Minor version.
    #[serde(default)]
    pub minor: Option<i64>,
    /// Patch level.
    #[serde(default)]
    pub patch: Option<i64>,
    /// The version as people read it.
    #[serde(default)]
    pub human_readable: Option<String>,
    /// The root configuration it loaded.
    #[serde(default)]
    pub loaded_config_file_name: Option<String>,
    /// The files it included (i3 only; without the root).
    #[serde(default)]
    pub included_config_file_names: Vec<String>,
}

/// The version reply.
pub fn version(probes: &Probes) -> Option<Version> {
    from(probes, WM_VERSION)
}

/// An output's rectangle.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rect {
    /// Left edge.
    #[serde(default)]
    pub x: i64,
    /// Top edge.
    #[serde(default)]
    pub y: i64,
    /// Width.
    #[serde(default)]
    pub width: i64,
    /// Height.
    #[serde(default)]
    pub height: i64,
}

/// One output, as both window managers list it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Output {
    /// Its name.
    pub name: String,
    /// Whether it is in use.
    #[serde(default)]
    pub active: bool,
    /// Whether it is the primary output; always `false` on sway.
    #[serde(default)]
    pub primary: bool,
    /// Where it is.
    #[serde(default)]
    pub rect: Rect,
    /// The workspace it shows.
    #[serde(default)]
    pub current_workspace: Option<String>,
    /// The make (sway only).
    #[serde(default)]
    pub make: Option<String>,
    /// The model (sway only).
    #[serde(default)]
    pub model: Option<String>,
    /// The serial number (sway only).
    #[serde(default)]
    pub serial: Option<String>,
}

impl Output {
    /// Make, model and serial joined with single spaces, as sway names an
    /// output by identifier; `None` when one of them is missing.
    pub fn identifier(&self) -> Option<String> {
        Some(format!(
            "{} {} {}",
            self.make.as_deref()?,
            self.model.as_deref()?,
            self.serial.as_deref()?
        ))
    }

    /// Whether this is i3's pseudo-output for the whole X screen.
    pub fn is_xroot(&self) -> bool {
        self.name.starts_with("xroot-")
    }
}

/// The outputs, in the reply's order. On i3 `make`, `model` and `serial`
/// are dropped; on sway `primary` is always `false`.
pub fn outputs(probes: &Probes, session: Session) -> Option<Vec<Output>> {
    let mut outputs: Vec<Output> = from(probes, WM_OUTPUTS)?;
    for output in &mut outputs {
        match session {
            Session::Sway => output.primary = false,
            _ => {
                output.make = None;
                output.model = None;
                output.serial = None;
            }
        }
    }
    Some(outputs)
}

/// One workspace.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Workspace {
    /// Its name.
    pub name: String,
    /// Its number, when it has one.
    #[serde(default)]
    pub num: Option<i64>,
    /// The output it is on.
    #[serde(default)]
    pub output: Option<String>,
    /// Whether it is visible.
    #[serde(default)]
    pub visible: bool,
    /// Whether it has the focus.
    #[serde(default)]
    pub focused: bool,
}

/// The workspaces, in the reply's order.
pub fn workspaces(probes: &Probes) -> Option<Vec<Workspace>> {
    from(probes, WM_WORKSPACES)
}

/// The X11 screen and its monitors.
pub fn screen(probes: &Probes) -> Option<Screen> {
    from(probes, X11_SCREEN)
}

/// One bar.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Bar {
    /// Its id.
    pub id: String,
    /// `dock`, `hide`, …
    pub mode: Option<String>,
    /// `top` or `bottom`.
    pub position: Option<String>,
    /// The outputs it puts the tray on, as configured. On sway a reply
    /// without the list stands for every output, `["*"]`.
    pub tray_outputs: Vec<String>,
    /// Its status command.
    pub status_command: Option<String>,
    /// The outputs it is drawn on, as configured; `None` when the reply
    /// has no list. Not part of what `live` shows.
    #[serde(skip)]
    pub outputs: Option<Vec<String>>,
}

#[derive(Deserialize)]
struct BarReply {
    #[serde(default)]
    mode: Option<String>,
    #[serde(default)]
    position: Option<String>,
    #[serde(default)]
    tray_outputs: Option<Vec<String>>,
    #[serde(default)]
    status_command: Option<String>,
    #[serde(default)]
    outputs: Option<Vec<String>>,
}

/// The bars, in the order of the bar-id list. A bar whose configuration
/// is missing or of another shape is left out.
pub fn bars(probes: &Probes, session: Session) -> Option<Vec<Bar>> {
    let ids: Vec<String> = from(probes, WM_BAR_IDS)?;
    let replies = probes.data(WM_BARS)?.as_object()?;
    let bars = ids
        .into_iter()
        .filter_map(|id| {
            let reply: BarReply = serde_json::from_value(replies.get(&id)?.clone()).ok()?;
            let tray_outputs = match (reply.tray_outputs, session) {
                (Some(list), _) => list,
                (None, Session::Sway) => vec!["*".to_owned()],
                (None, _) => Vec::new(),
            };
            Some(Bar {
                id,
                mode: reply.mode,
                position: reply.position,
                tray_outputs,
                status_command: reply.status_command,
                outputs: reply.outputs,
            })
        })
        .collect();
    Some(bars)
}

/// A file i3 read, with the contents it read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedFile {
    /// Its path.
    pub path: String,
    /// The contents as read.
    pub raw: String,
    /// The contents with variables replaced.
    pub replaced: String,
}

/// The running configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoadedConfig {
    /// i3: every file it read, the root configuration first.
    Files(Vec<LoadedFile>),
    /// sway: the root configuration's text only.
    Root(String),
}

#[derive(Deserialize)]
struct ConfigReply {
    #[serde(default)]
    config: Option<String>,
    #[serde(default)]
    included_configs: Option<Vec<IncludedConfig>>,
}

#[derive(Deserialize)]
struct IncludedConfig {
    path: String,
    #[serde(default)]
    raw_contents: String,
    #[serde(default)]
    variable_replaced_contents: String,
}

/// The running configuration: on i3 the file list of `GET_CONFIG`; on
/// sway its root text.
pub fn config(probes: &Probes, session: Session) -> Option<LoadedConfig> {
    let reply: ConfigReply = from(probes, WM_CONFIG)?;
    match session {
        Session::Sway => reply.config.map(LoadedConfig::Root),
        _ => {
            let files = reply.included_configs?;
            Some(LoadedConfig::Files(
                files
                    .into_iter()
                    .map(|f| LoadedFile {
                        path: f.path,
                        raw: f.raw_contents,
                        replaced: f.variable_replaced_contents,
                    })
                    .collect(),
            ))
        }
    }
}

/// A resource database: names and values in the database's order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Database(pub Vec<(String, String)>);

impl Database {
    /// Reads a database printed one `name: value` per line: the name is
    /// what comes before the first colon, the value what comes after it
    /// and one following run of blanks. This reads both the
    /// `RESOURCE_MANAGER` property (`name:\tvalue`) and the trawl query
    /// (`name :\tvalue`). Lines without a colon are left out; for a name
    /// listed twice the last value counts, at the first one's place.
    pub fn parse(text: &str) -> Database {
        let mut entries: Vec<(String, String)> = Vec::new();
        for line in text.lines() {
            let Some((name, value)) = line.split_once(':') else {
                continue;
            };
            let name = name.trim_matches(is_blank);
            if name.is_empty() {
                continue;
            }
            let value = value.trim_start_matches(is_blank).to_owned();
            match entries.iter_mut().find(|(n, _)| n == name) {
                Some(entry) => entry.1 = value,
                None => entries.push((name.to_owned(), value)),
            }
        }
        Database(entries)
    }

    /// A name's value.
    pub fn get(&self, name: &str) -> Option<&str> {
        self.0
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }
}

impl Serialize for Database {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let mut map = serializer.serialize_map(Some(self.0.len()))?;
        for (name, value) in &self.0 {
            map.serialize_entry(name, value)?;
        }
        map.end()
    }
}

/// A space or a tab.
pub fn is_blank(c: char) -> bool {
    c == ' ' || c == '\t'
}

/// The name of the probe holding the loaded resources of a session.
pub fn resources_probe(session: Session) -> &'static str {
    match session {
        Session::Sway => TRAWL_RESOURCES,
        _ => X11_RESOURCES,
    }
}

/// The loaded resource database. An unset `RESOURCE_MANAGER` property is
/// an empty database.
pub fn resources(probes: &Probes, session: Session) -> Option<Database> {
    match probes.data(resources_probe(session))? {
        Value::Null => Some(Database::default()),
        Value::String(text) => Some(Database::parse(text)),
        _ => None,
    }
}

/// One user unit.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct Unit {
    /// Its name.
    pub unit: String,
    /// `loaded`, `not-found`, …
    #[serde(default)]
    pub load_state: Option<String>,
    /// `active`, `failed`, …
    #[serde(default)]
    pub active_state: Option<String>,
    /// `running`, `auto-restart`, …
    #[serde(default)]
    pub sub_state: Option<String>,
    /// `success`, `exit-code`, `start-limit-hit`, …
    #[serde(default)]
    pub result: Option<String>,
    /// How often the manager restarted it.
    #[serde(default)]
    pub n_restarts: Option<u64>,
}

/// The units the checks name.
pub fn units(probes: &Probes) -> Option<Vec<Unit>> {
    from(probes, SYSTEMD_UNITS)
}

/// One queued owner of the notification name.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct Queued {
    /// Its unique name.
    pub name: String,
    /// Its process id.
    #[serde(default)]
    pub pid: Option<u32>,
    /// Its `GetServerInformation` answer: name, vendor, version, spec.
    #[serde(default)]
    pub server: Option<Vec<String>>,
}

/// The notification name's owner and queue.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct Notifications {
    /// The current owner.
    #[serde(default)]
    pub owner: Option<String>,
    /// Every queued owner, the current one first.
    #[serde(default)]
    pub queue: Vec<Queued>,
}

/// The notification name's owner and queue.
pub fn notifications(probes: &Probes) -> Option<Notifications> {
    from(probes, BUS_NOTIFICATIONS)
}

/// How reading the colour scheme went.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ColorScheme {
    /// It answered.
    Value(Value),
    /// An error reply.
    Error {
        /// The error's name.
        name: String,
        /// Its message.
        message: String,
    },
    /// No reply in time.
    Timeout,
}

/// The desktop portal, as the bus shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Portal {
    /// The name's owner.
    pub owner: Option<String>,
    /// Whether the bus can start it.
    pub activatable: bool,
    /// The interfaces its object offers, when introspection answered.
    pub interfaces: Option<Vec<String>>,
    /// Reading the colour scheme, when it was read.
    pub color_scheme: Option<ColorScheme>,
}

/// The desktop portal.
pub fn portal(probes: &Probes) -> Option<Portal> {
    let data = probes.data(BUS_PORTAL)?.as_object()?;
    let owner = match data.get("owner") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.clone()),
        Some(_) => return None,
    };
    let activatable = data.get("activatable").and_then(Value::as_bool)?;
    let interfaces = data
        .get("interfaces")
        .and_then(|v| serde_json::from_value(v.clone()).ok());
    let color_scheme = data.get("color_scheme").and_then(|c| {
        let c = c.as_object()?;
        if let Some(value) = c.get("value") {
            return Some(ColorScheme::Value(value.clone()));
        }
        if let Some(error) = c.get("error") {
            let text = |key: &str| {
                error
                    .get(key)
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned()
            };
            return Some(ColorScheme::Error {
                name: text("name"),
                message: text("message"),
            });
        }
        c.get("timeout")
            .and_then(Value::as_bool)
            .filter(|t| *t)
            .map(|_| ColorScheme::Timeout)
    });
    Some(Portal {
        owner,
        activatable,
        interfaces,
        color_scheme,
    })
}

/// One journal entry, as the checks and `live` read it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Entry {
    /// `_SYSTEMD_USER_UNIT`, or `UNIT` without it.
    pub unit: Option<String>,
    /// `PRIORITY`, when it is a number.
    pub priority: Option<i64>,
    /// `MESSAGE`.
    pub message: Option<String>,
    /// `__REALTIME_TIMESTAMP`, microseconds, when it is a number.
    pub timestamp: Option<i64>,
}

/// The journal entries, oldest first.
pub fn journal(probes: &Probes) -> Option<Vec<Entry>> {
    let entries = probes.data(JOURNAL)?.as_array()?;
    Some(
        entries
            .iter()
            .map(|entry| {
                let number = |name: &str| journal::field(entry, name)?.trim().parse().ok();
                Entry {
                    unit: journal::field(entry, "_SYSTEMD_USER_UNIT")
                        .or_else(|| journal::field(entry, "UNIT")),
                    priority: number("PRIORITY"),
                    message: journal::field(entry, "MESSAGE"),
                    timestamp: number("__REALTIME_TIMESTAMP"),
                }
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::probe::{Answer, Recording};
    use serde_json::json;

    fn replay(session: Session, probes: &[(&str, Value)]) -> Probes {
        Probes::replay(Recording {
            session: Some(session),
            socket: None,
            recorded_at: None,
            probes: probes
                .iter()
                .map(|(n, d)| ((*n).to_owned(), Answer::ok(d.clone())))
                .collect::<BTreeMap<_, _>>(),
        })
    }

    #[test]
    fn databases_of_both_stores() {
        let x = Database::parse("*background:\t#000\nwm.bar.trayoutput:\tprimary\nempty:\t\n");
        assert_eq!(x.get("wm.bar.trayoutput"), Some("primary"));
        assert_eq!(x.get("empty"), Some(""));
        assert_eq!(x.get("*background"), Some("#000"));
        let trawl = Database::parse("a.b :\tone two\nc :\t\nno colon\nurl :\thttp://x");
        assert_eq!(
            trawl.0,
            [
                ("a.b".to_owned(), "one two".to_owned()),
                ("c".to_owned(), String::new()),
                ("url".to_owned(), "http://x".to_owned())
            ]
        );
        assert_eq!(
            serde_json::to_string(&trawl).unwrap(),
            r#"{"a.b":"one two","c":"","url":"http://x"}"#
        );
    }

    #[test]
    fn bars_tray_lists_per_session() {
        let probes = [
            (WM_BAR_IDS, json!(["b1", "b2", "gone"])),
            (
                WM_BARS,
                json!({"b2": {"id": "b2", "mode": "dock", "tray_outputs": ["HDMI-1"]},
                       "b1": {"id": "b1", "position": "top"}}),
            ),
        ];
        let sway = bars(&replay(Session::Sway, &probes), Session::Sway).unwrap();
        assert_eq!(sway.len(), 2);
        assert_eq!(sway[0].id, "b1");
        assert_eq!(sway[0].tray_outputs, ["*"]);
        assert_eq!(sway[1].tray_outputs, ["HDMI-1"]);
        let i3 = bars(&replay(Session::I3, &probes), Session::I3).unwrap();
        assert!(i3[0].tray_outputs.is_empty());
    }

    #[test]
    fn outputs_in_one_shape() {
        let reply = json!([{"name": "HEADLESS-1", "active": true, "primary": true,
            "rect": {"x": 0, "y": 0, "width": 800, "height": 600},
            "make": "headless", "model": "headless", "serial": "Unknown"}]);
        let sway = outputs(
            &replay(Session::Sway, &[(WM_OUTPUTS, reply.clone())]),
            Session::Sway,
        )
        .unwrap();
        assert!(!sway[0].primary);
        assert_eq!(
            sway[0].identifier().as_deref(),
            Some("headless headless Unknown")
        );
        let i3 = outputs(&replay(Session::I3, &[(WM_OUTPUTS, reply)]), Session::I3).unwrap();
        assert!(i3[0].primary);
        assert_eq!(i3[0].make, None);
    }

    #[test]
    fn journal_entries_and_the_unit_fallback() {
        let probes = replay(
            Session::I3,
            &[(
                JOURNAL,
                json!([
                    {"_SYSTEMD_USER_UNIT": "a.service", "UNIT": "b.service", "PRIORITY": "3",
                     "MESSAGE": [104, 105], "__REALTIME_TIMESTAMP": "1700000000000000"},
                    {"UNIT": "b.service", "PRIORITY": "x", "MESSAGE": null}
                ]),
            )],
        );
        let entries = journal(&probes).unwrap();
        assert_eq!(entries[0].unit.as_deref(), Some("a.service"));
        assert_eq!(entries[0].priority, Some(3));
        assert_eq!(entries[0].message.as_deref(), Some("hi"));
        assert_eq!(entries[0].timestamp, Some(1_700_000_000_000_000));
        assert_eq!(entries[1].unit.as_deref(), Some("b.service"));
        assert_eq!(entries[1].priority, None);
        assert_eq!(entries[1].message, None);
    }

    #[test]
    fn the_portal_and_its_colour_scheme() {
        let probes = replay(
            Session::Sway,
            &[(
                BUS_PORTAL,
                json!({"owner": null, "activatable": true, "interfaces": null,
                       "settings_version": null,
                       "color_scheme": {"error": {"name": "e.N", "message": "m"}}}),
            )],
        );
        let portal = portal(&probes).unwrap();
        assert_eq!(portal.owner, None);
        assert!(portal.activatable);
        assert_eq!(portal.interfaces, None);
        assert_eq!(
            portal.color_scheme,
            Some(ColorScheme::Error {
                name: "e.N".into(),
                message: "m".into()
            })
        );
    }

    #[test]
    fn a_database_skips_lines_without_a_name_and_keeps_the_last_value_of_a_name() {
        let db = Database::parse("a:\t1\n:\tnameless\n \t:\tblank name\nno colon\nb :\t2\na:\t3\n");
        assert_eq!(
            db.0,
            [
                ("a".to_owned(), "3".to_owned()),
                ("b".to_owned(), "2".to_owned()),
            ]
        );
    }

    #[test]
    fn unset_resources_are_an_empty_database_and_other_answers_none() {
        let unset = replay(Session::I3, &[(X11_RESOURCES, Value::Null)]);
        assert_eq!(resources(&unset, Session::I3), Some(Database::default()));
        let set = replay(Session::Sway, &[(TRAWL_RESOURCES, json!("a :\tb\n"))]);
        assert_eq!(resources(&set, Session::Sway).unwrap().get("a"), Some("b"));
        let odd = replay(Session::Sway, &[(TRAWL_RESOURCES, json!(5))]);
        assert_eq!(resources(&odd, Session::Sway), None);
        assert_eq!(resources(&odd, Session::I3), None);
    }

    #[test]
    fn a_portal_owner_that_is_no_string_is_no_portal() {
        let probes = replay(
            Session::Sway,
            &[(BUS_PORTAL, json!({ "owner": 7, "activatable": true }))],
        );
        assert_eq!(portal(&probes), None);
    }

    #[test]
    fn a_running_portal_with_its_colour_scheme_value_or_timeout() {
        let of = |data: Value| portal(&replay(Session::Sway, &[(BUS_PORTAL, data)])).unwrap();
        let running = of(json!({
            "owner": ":1.9",
            "activatable": true,
            "interfaces": ["org.freedesktop.portal.Settings"],
            "color_scheme": { "value": 1 },
        }));
        assert_eq!(running.owner.as_deref(), Some(":1.9"));
        assert_eq!(
            running.interfaces,
            Some(vec!["org.freedesktop.portal.Settings".to_owned()])
        );
        assert_eq!(running.color_scheme, Some(ColorScheme::Value(json!(1))));
        let slow = of(json!({ "activatable": false, "color_scheme": { "timeout": true } }));
        assert_eq!(slow.owner, None);
        assert_eq!(slow.color_scheme, Some(ColorScheme::Timeout));
        let none = of(json!({ "activatable": false, "color_scheme": { "timeout": false } }));
        assert_eq!(none.color_scheme, None);
    }
}
