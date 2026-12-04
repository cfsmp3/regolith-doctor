//! Probes: what the running session answers when asked.
//!
//! The file checks read the system's files; the live checks also need
//! what only a running session knows: the configuration and resources it
//! loaded, its outputs, workspaces and bars, who owns names on its bus,
//! the state of its user units and what they logged. Each of those is a
//! *probe*, with a name (`wm.outputs`, `bus.portal`, …) and an
//! [`Answer`]: a [`Status`], an error text and the data.
//!
//! A probe answers live (root `/`, no `--snapshot`), from a recording
//! (`--snapshot`), or not at all. Live probes speak each protocol
//! themselves, with timeouts: i3 and sway IPC ([`ipc`]), D-Bus on the
//! session bus ([`dbus`]), the X11 core protocol ([`x11`]); the journal
//! is the output of the one program the doctor may start ([`journal`]).
//! They are gathered lazily, a group at a time, the first time a check
//! asks, so that a run that needs no session fact asks nothing.
//! [`snapshot`] saves every answer in one document and loads it back.
//! [`view`] reads the answers into the shapes the checks and the `live`
//! command share.

pub mod action;
pub mod dbus;
pub mod ipc;
pub mod journal;
pub mod snapshot;
pub mod view;
pub mod x11;

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::finding::Session;

/// How long one IPC request may wait for its reply.
pub const IPC_TIMEOUT: Duration = Duration::from_secs(5);
/// How long one D-Bus method call may wait for its reply.
pub const DBUS_TIMEOUT: Duration = Duration::from_secs(5);
/// How long one X11 request may wait for its reply.
pub const X11_TIMEOUT: Duration = Duration::from_secs(5);
/// How long the journal call may run.
pub const JOURNAL_TIMEOUT: Duration = Duration::from_secs(10);

/// `GET_VERSION`.
pub const WM_VERSION: &str = "wm.version";
/// `GET_OUTPUTS`.
pub const WM_OUTPUTS: &str = "wm.outputs";
/// `GET_WORKSPACES`.
pub const WM_WORKSPACES: &str = "wm.workspaces";
/// `GET_BAR_CONFIG` without a payload: the bar ids.
pub const WM_BAR_IDS: &str = "wm.bar_ids";
/// `GET_BAR_CONFIG` of every bar, by id.
pub const WM_BARS: &str = "wm.bars";
/// `GET_CONFIG`.
pub const WM_CONFIG: &str = "wm.config";
/// `GET_BINDING_STATE`.
pub const WM_BINDING_STATE: &str = "wm.binding_state";
/// The X11 root window's `RESOURCE_MANAGER` (i3).
pub const X11_RESOURCES: &str = "x11.resources";
/// The resource daemon's `Query("")` (sway).
pub const TRAWL_RESOURCES: &str = "trawl.resources";
/// The owner and queue of `org.freedesktop.Notifications`.
pub const BUS_NOTIFICATIONS: &str = "bus.notifications";
/// The desktop portal.
pub const BUS_PORTAL: &str = "bus.portal";
/// The user units the checks name.
pub const SYSTEMD_UNITS: &str = "systemd.units";
/// The user manager's environment.
pub const SYSTEMD_ENVIRONMENT: &str = "systemd.environment";
/// The compositor's journal entries.
pub const JOURNAL: &str = "journal";
/// The session's `XDG_SESSION_TYPE` and `DESKTOP_SESSION`.
pub const SESSION_ENVIRONMENT: &str = "session.environment";
/// The running kernel's identity, as `uname -snrvm` prints it.
pub const SYSTEM_UNAME: &str = "system.uname";

/// Where the running kernel publishes its identity.
pub const KERNEL_DIR: &str = "/proc/sys/kernel";

/// Every probe, in the order a snapshot lists them.
pub const ALL: [&str; 16] = [
    WM_VERSION,
    WM_OUTPUTS,
    WM_WORKSPACES,
    WM_BAR_IDS,
    WM_BARS,
    WM_CONFIG,
    WM_BINDING_STATE,
    X11_RESOURCES,
    TRAWL_RESOURCES,
    BUS_NOTIFICATIONS,
    BUS_PORTAL,
    SYSTEMD_UNITS,
    SYSTEMD_ENVIRONMENT,
    JOURNAL,
    SESSION_ENVIRONMENT,
    SYSTEM_UNAME,
];

/// Regolith's compositor unit (picom).
pub const COMPOSITOR_UNIT: &str = "regolith-compositor-picom.service";

/// The user units the checks name, in the checks' order.
pub const UNITS: [&str; 1] = [COMPOSITOR_UNIT];

/// The notification name.
pub const NOTIFICATIONS: &str = "org.freedesktop.Notifications";
/// The desktop portal's name.
pub const PORTAL: &str = "org.freedesktop.portal.Desktop";
/// The desktop portal's object.
pub const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
/// The systemd user manager's name.
pub const SYSTEMD: &str = "org.freedesktop.systemd1";
/// The systemd user manager's object.
pub const SYSTEMD_PATH: &str = "/org/freedesktop/systemd1";
/// The systemd manager interface.
pub const SYSTEMD_MANAGER: &str = "org.freedesktop.systemd1.Manager";
/// The properties interface.
pub const PROPERTIES: &str = "org.freedesktop.DBus.Properties";

/// How a probe went.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    /// It answered.
    Ok,
    /// It could not be made: no address, no socket, no program.
    Unavailable,
    /// It did not answer in time.
    Timeout,
    /// It failed in flight.
    Error,
}

impl Status {
    /// The status word.
    pub fn as_str(self) -> &'static str {
        match self {
            Status::Ok => "ok",
            Status::Unavailable => "unavailable",
            Status::Timeout => "timeout",
            Status::Error => "error",
        }
    }
}

/// One probe's answer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Answer {
    /// How it went.
    pub status: Status,
    /// What went wrong; `None` unless the status is [`Status::Error`].
    #[serde(default)]
    pub error: Option<String>,
    /// The answer's data; `null` unless the status is [`Status::Ok`].
    #[serde(default)]
    pub data: Value,
}

static UNAVAILABLE: Answer = Answer {
    status: Status::Unavailable,
    error: None,
    data: Value::Null,
};

impl Answer {
    /// An answer.
    pub fn ok(data: Value) -> Answer {
        Answer {
            status: Status::Ok,
            error: None,
            data,
        }
    }

    /// No answer could be asked for.
    pub fn unavailable() -> Answer {
        UNAVAILABLE.clone()
    }

    /// No answer in time.
    pub fn timeout() -> Answer {
        Answer {
            status: Status::Timeout,
            error: None,
            data: Value::Null,
        }
    }

    /// A failure in flight.
    pub fn error(text: impl Into<String>) -> Answer {
        Answer {
            status: Status::Error,
            error: Some(text.into()),
            data: Value::Null,
        }
    }

    /// The data, when the probe answered.
    pub fn data(&self) -> Option<&Value> {
        (self.status == Status::Ok).then_some(&self.data)
    }

    /// The same status (and error) with no data.
    fn failure(&self) -> Answer {
        Answer {
            status: self.status,
            error: self.error.clone(),
            data: Value::Null,
        }
    }
}

/// The environment a live probe reads: these variables and no others.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LiveEnv {
    /// `SWAYSOCK`.
    pub swaysock: Option<OsString>,
    /// `I3SOCK`.
    pub i3sock: Option<OsString>,
    /// `DBUS_SESSION_BUS_ADDRESS`.
    pub bus_address: Option<OsString>,
    /// `DISPLAY`.
    pub display: Option<OsString>,
    /// `XAUTHORITY`.
    pub xauthority: Option<OsString>,
    /// `XDG_RUNTIME_DIR`.
    pub runtime_dir: Option<OsString>,
    /// `HOME`.
    pub home: Option<OsString>,
    /// `XDG_SESSION_TYPE`, for the `session.environment` probe.
    pub session_type: Option<OsString>,
    /// `DESKTOP_SESSION`, for the `session.environment` probe.
    pub desktop_session: Option<OsString>,
}

impl LiveEnv {
    /// The variables of this process.
    pub fn from_process() -> LiveEnv {
        let var = |name: &str| std::env::var_os(name);
        LiveEnv {
            swaysock: var("SWAYSOCK"),
            i3sock: var("I3SOCK"),
            bus_address: var("DBUS_SESSION_BUS_ADDRESS"),
            display: var("DISPLAY"),
            xauthority: var("XAUTHORITY"),
            runtime_dir: var("XDG_RUNTIME_DIR"),
            home: var("HOME"),
            session_type: var("XDG_SESSION_TYPE"),
            desktop_session: var("DESKTOP_SESSION"),
        }
    }

    /// The window manager socket to try: `SWAYSOCK`, or `I3SOCK` when
    /// `SWAYSOCK` is unset or empty.
    pub fn wm_socket(&self) -> Option<PathBuf> {
        let set = |v: &Option<OsString>| v.as_ref().filter(|v| !v.is_empty()).cloned();
        set(&self.swaysock)
            .or_else(|| set(&self.i3sock))
            .map(PathBuf::from)
    }

    /// The session bus address.
    pub fn bus(&self) -> Option<dbus::Address> {
        dbus::session_address(
            self.bus_address.as_ref().and_then(|v| v.to_str()),
            self.runtime_dir.as_ref().and_then(|v| v.to_str()),
        )
    }
}

/// Every probe's answer, as a snapshot records it.
#[derive(Debug, Clone, PartialEq)]
pub struct Recording {
    /// The window manager session the answers come from.
    pub session: Option<Session>,
    /// The IPC socket that answered, when there was one.
    pub socket: Option<String>,
    /// When it was recorded, RFC 3339 UTC to the second, when known.
    pub recorded_at: Option<String>,
    /// Answers by probe name.
    pub probes: BTreeMap<String, Answer>,
}

impl Recording {
    /// The snapshot document.
    pub fn to_json(&self) -> Value {
        let probes: serde_json::Map<String, Value> = ALL
            .iter()
            .filter_map(|name| {
                let answer = self.probes.get(*name)?;
                Some((
                    (*name).to_owned(),
                    serde_json::to_value(answer).unwrap_or(Value::Null),
                ))
            })
            .collect();
        json!({
            "schema_version": snapshot::SCHEMA_VERSION,
            "session": self.session,
            "socket": self.socket,
            "recorded_at": self.recorded_at,
            "probes": probes,
        })
    }
}

/// Where the answers come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    /// The running session.
    Live,
    /// A snapshot.
    Snapshot,
}

/// The probes of one run.
pub struct Probes {
    mode: Mode,
}

enum Mode {
    /// Nothing is probed: another root without a snapshot.
    Off,
    /// Answers come from a snapshot.
    Replay(Recording),
    /// Answers come from the running session.
    Live(Box<Live>),
}

impl std::fmt::Debug for Probes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match &self.mode {
            Mode::Off => "Probes(off)",
            Mode::Replay(_) => "Probes(snapshot)",
            Mode::Live(_) => "Probes(live)",
        })
    }
}

impl Default for Probes {
    fn default() -> Self {
        Probes::off()
    }
}

impl Probes {
    /// No probes at all.
    pub fn off() -> Probes {
        Probes { mode: Mode::Off }
    }

    /// Answers from a recording.
    pub fn replay(recording: Recording) -> Probes {
        Probes {
            mode: Mode::Replay(recording),
        }
    }

    /// Live answers from the session `env` describes. `home` is the run's
    /// home (the `XAUTHORITY` fallback); the journal is read only when
    /// `journal` is set.
    pub fn live(env: LiveEnv, home: Option<PathBuf>, journal: bool) -> Probes {
        Probes {
            mode: Mode::Live(Box::new(Live {
                env,
                home,
                journal,
                version: OnceLock::new(),
                wm: OnceLock::new(),
                resources: OnceLock::new(),
                bus: OnceLock::new(),
                systemd: OnceLock::new(),
                journal_answer: OnceLock::new(),
                environment: OnceLock::new(),
                uname: OnceLock::new(),
            })),
        }
    }

    /// Whether the answers come from the running session.
    pub fn is_live(&self) -> bool {
        matches!(self.mode, Mode::Live(_))
    }

    /// The live environment, when probing live.
    pub fn env(&self) -> Option<&LiveEnv> {
        match &self.mode {
            Mode::Live(live) => Some(&live.env),
            _ => None,
        }
    }

    /// Whether there is any session data: a snapshot, or a running
    /// session found live. Without it the live checks are skipped.
    pub fn has_session_data(&self) -> bool {
        match &self.mode {
            Mode::Off => false,
            Mode::Replay(_) => true,
            Mode::Live(live) => live.version().session.is_some(),
        }
    }

    /// Where the session data comes from: `None` without any.
    pub fn source(&self) -> Option<Source> {
        match &self.mode {
            Mode::Off => None,
            Mode::Replay(_) => Some(Source::Snapshot),
            Mode::Live(live) => live.version().session.map(|_| Source::Live),
        }
    }

    /// The window manager session the answers come from.
    pub fn session(&self) -> Option<Session> {
        match &self.mode {
            Mode::Off => None,
            Mode::Replay(recording) => recording.session,
            Mode::Live(live) => live.version().session,
        }
    }

    /// The IPC socket that answered.
    pub fn socket(&self) -> Option<&str> {
        match &self.mode {
            Mode::Off => None,
            Mode::Replay(recording) => recording.socket.as_deref(),
            Mode::Live(live) => live.version().socket.as_deref(),
        }
    }

    /// A probe's answer; a probe nobody recorded is unavailable.
    pub fn answer(&self, name: &str) -> &Answer {
        match &self.mode {
            Mode::Off => &UNAVAILABLE,
            Mode::Replay(recording) => recording.probes.get(name).unwrap_or(&UNAVAILABLE),
            Mode::Live(live) => live.answer(name),
        }
    }

    /// A probe's data, when it answered.
    pub fn data(&self, name: &str) -> Option<&Value> {
        self.answer(name).data()
    }

    /// Every probe's answer, asking each one now when live. The time of
    /// the recording is left for the caller to set.
    pub fn record(&self) -> Recording {
        Recording {
            session: self.session(),
            socket: self.socket().map(str::to_owned),
            recorded_at: None,
            probes: ALL
                .iter()
                .map(|name| ((*name).to_owned(), self.answer(name).clone()))
                .collect(),
        }
    }
}

/// The window manager's `GET_VERSION`, which tells the session.
#[derive(Debug)]
struct Version {
    session: Option<Session>,
    socket: Option<String>,
    answer: Answer,
}

/// Live answers, each group asked once, when first needed.
struct Live {
    env: LiveEnv,
    home: Option<PathBuf>,
    journal: bool,
    version: OnceLock<Version>,
    wm: OnceLock<BTreeMap<&'static str, Answer>>,
    resources: OnceLock<[Answer; 2]>,
    bus: OnceLock<[Answer; 2]>,
    systemd: OnceLock<[Answer; 2]>,
    journal_answer: OnceLock<Answer>,
    environment: OnceLock<Answer>,
    uname: OnceLock<Answer>,
}

impl Live {
    fn version(&self) -> &Version {
        self.version.get_or_init(|| ask_version(&self.env))
    }

    fn answer(&self, name: &str) -> &Answer {
        match name {
            WM_VERSION => &self.version().answer,
            WM_OUTPUTS | WM_WORKSPACES | WM_BAR_IDS | WM_BARS | WM_CONFIG | WM_BINDING_STATE => {
                self.wm
                    .get_or_init(|| ask_wm(self.version()))
                    .get(name)
                    .unwrap_or(&UNAVAILABLE)
            }
            X11_RESOURCES | TRAWL_RESOURCES => {
                let [x11, trawl] = self
                    .resources
                    .get_or_init(|| ask_resources(&self.env, self.home.as_deref(), self.version()));
                if name == X11_RESOURCES { x11 } else { trawl }
            }
            BUS_NOTIFICATIONS | BUS_PORTAL => {
                let [notifications, portal] = self.bus.get_or_init(|| ask_bus(&self.env));
                if name == BUS_NOTIFICATIONS {
                    notifications
                } else {
                    portal
                }
            }
            SYSTEMD_UNITS | SYSTEMD_ENVIRONMENT => {
                let [units, environment] = self.systemd.get_or_init(|| ask_systemd(&self.env));
                if name == SYSTEMD_UNITS {
                    units
                } else {
                    environment
                }
            }
            JOURNAL => self.journal_answer.get_or_init(|| {
                if !self.journal {
                    return Answer::unavailable();
                }
                match journal::read(
                    self.env.home.as_ref(),
                    self.env.runtime_dir.as_ref(),
                    JOURNAL_TIMEOUT,
                ) {
                    journal::Outcome::Entries(entries) => Answer::ok(Value::Array(entries)),
                    journal::Outcome::Unavailable => Answer::unavailable(),
                    journal::Outcome::Malformed(why) => Answer::error(why),
                }
            }),
            SESSION_ENVIRONMENT => self
                .environment
                .get_or_init(|| session_environment(&self.env)),
            SYSTEM_UNAME => self.uname.get_or_init(|| uname(Path::new(KERNEL_DIR))),
            _ => &UNAVAILABLE,
        }
    }
}

/// The two session variables, each a string or `null`.
fn session_environment(env: &LiveEnv) -> Answer {
    let text = |v: &Option<OsString>| v.as_ref().map(|v| v.to_string_lossy().into_owned());
    Answer::ok(json!({
        "XDG_SESSION_TYPE": text(&env.session_type),
        "DESKTOP_SESSION": text(&env.desktop_session),
    }))
}

/// The kernel identity from `ostype`, `hostname`, `osrelease`, `version`
/// and `arch` in `dir` (`/proc/sys/kernel` when live), each without its
/// final newline: `uname -snrvm`'s five fields. An error when any of them
/// cannot be read.
pub fn uname(dir: &Path) -> Answer {
    let mut data = serde_json::Map::new();
    for (field, file) in [
        ("sysname", "ostype"),
        ("nodename", "hostname"),
        ("release", "osrelease"),
        ("version", "version"),
        ("machine", "arch"),
    ] {
        let path = dir.join(file);
        match std::fs::read(&path) {
            Ok(bytes) => {
                let text = String::from_utf8_lossy(&bytes);
                let value = text.strip_suffix('\n').unwrap_or(&text);
                data.insert(field.to_owned(), Value::String(value.to_owned()));
            }
            Err(e) => return Answer::error(format!("cannot read {}: {e}", path.display())),
        }
    }
    Answer::ok(Value::Object(data))
}

/// An IPC failure as an answer.
fn ipc_answer(error: ipc::IpcError) -> Answer {
    match error {
        ipc::IpcError::Unavailable(_) => Answer::unavailable(),
        ipc::IpcError::Timeout => Answer::timeout(),
        ipc::IpcError::Failed(why) => Answer::error(why),
    }
}

/// Asks the socket of `SWAYSOCK` or `I3SOCK` for its version: a reply
/// with `"variant": "sway"` is sway, any other reply i3.
fn ask_version(env: &LiveEnv) -> Version {
    let none = |answer| Version {
        session: None,
        socket: None,
        answer,
    };
    let Some(path) = env.wm_socket() else {
        return none(Answer::unavailable());
    };
    let reply = ipc::Connection::connect(&path)
        .and_then(|mut c| c.request(ipc::GET_VERSION, b"", IPC_TIMEOUT));
    match reply {
        Ok(version) => {
            let session = if version.get("variant").and_then(Value::as_str) == Some("sway") {
                Session::Sway
            } else {
                Session::I3
            };
            Version {
                session: Some(session),
                socket: Some(path.to_string_lossy().into_owned()),
                answer: Answer::ok(version),
            }
        }
        Err(e) => none(ipc_answer(e)),
    }
}

/// Sequential requests on one connection, reconnecting after a request
/// that failed or timed out, since its reply may still come.
struct WmClient<'a> {
    path: &'a Path,
    connection: Option<ipc::Connection>,
}

impl WmClient<'_> {
    fn ask(&mut self, kind: u32, payload: &[u8]) -> Answer {
        if self.connection.is_none() {
            match ipc::Connection::connect(self.path) {
                Ok(c) => self.connection = Some(c),
                Err(e) => return ipc_answer(e),
            }
        }
        let Some(connection) = self.connection.as_mut() else {
            return Answer::unavailable();
        };
        match connection.request(kind, payload, IPC_TIMEOUT) {
            Ok(value) => Answer::ok(value),
            Err(e) => {
                self.connection = None;
                ipc_answer(e)
            }
        }
    }
}

/// The window manager's outputs, workspaces, bars, configuration and
/// binding state.
fn ask_wm(version: &Version) -> BTreeMap<&'static str, Answer> {
    let mut answers = BTreeMap::new();
    let Some(socket) = version
        .socket
        .as_deref()
        .filter(|_| version.session.is_some())
    else {
        return answers;
    };
    let mut client = WmClient {
        path: Path::new(socket),
        connection: None,
    };
    answers.insert(WM_OUTPUTS, client.ask(ipc::GET_OUTPUTS, b""));
    answers.insert(WM_WORKSPACES, client.ask(ipc::GET_WORKSPACES, b""));
    answers.insert(WM_CONFIG, client.ask(ipc::GET_CONFIG, b""));
    answers.insert(WM_BINDING_STATE, client.ask(ipc::GET_BINDING_STATE, b""));
    let ids = client.ask(ipc::GET_BAR_CONFIG, b"");
    let bars = match ids.data() {
        None => ids.failure(),
        Some(list) => match list.as_array().and_then(|l| {
            l.iter()
                .map(|v| v.as_str().map(str::to_owned))
                .collect::<Option<Vec<String>>>()
        }) {
            None => Answer::error("the bar id list is not a list of strings"),
            Some(list) => {
                let mut bars = serde_json::Map::new();
                let mut failed = None;
                for id in list {
                    let bar = client.ask(ipc::GET_BAR_CONFIG, id.as_bytes());
                    match bar.data() {
                        Some(data) => {
                            bars.insert(id, data.clone());
                        }
                        None => {
                            failed = Some(bar.failure());
                            break;
                        }
                    }
                }
                failed.unwrap_or_else(|| Answer::ok(Value::Object(bars)))
            }
        },
    };
    answers.insert(WM_BAR_IDS, ids);
    answers.insert(WM_BARS, bars);
    answers
}

/// The loaded resources: the X11 root window's property on i3, the
/// resource daemon's query on sway. The other one is unavailable.
fn ask_resources(env: &LiveEnv, home: Option<&Path>, version: &Version) -> [Answer; 2] {
    match version.session {
        Some(Session::I3) => [ask_x11(env, home), Answer::unavailable()],
        Some(Session::Sway) => [Answer::unavailable(), ask_trawl(env)],
        _ => [Answer::unavailable(), Answer::unavailable()],
    }
}

fn ask_x11(env: &LiveEnv, home: Option<&Path>) -> Answer {
    let Some(display) = env.display.as_ref().and_then(|d| d.to_str()) else {
        return Answer::unavailable();
    };
    let authority = env
        .xauthority
        .as_ref()
        .filter(|a| !a.is_empty())
        .map(PathBuf::from)
        .or_else(|| home.map(|h| h.join(".Xauthority")))
        .and_then(|path| std::fs::read(path).ok());
    match x11::resource_manager(display, authority.as_deref(), X11_TIMEOUT) {
        Ok(Some(bytes)) => Answer::ok(Value::String(String::from_utf8_lossy(&bytes).into_owned())),
        Ok(None) => Answer::ok(Value::Null),
        Err(x11::X11Error::Unavailable(_)) => Answer::unavailable(),
        Err(x11::X11Error::Timeout) => Answer::timeout(),
        Err(x11::X11Error::Failed(why)) => Answer::error(why),
    }
}

/// A connection to the session bus, or the answer every bus probe gets
/// without one.
fn open_bus(env: &LiveEnv) -> Result<dbus::Connection, Answer> {
    let address = env.bus().ok_or_else(Answer::unavailable)?;
    dbus::Connection::open(&address, DBUS_TIMEOUT).map_err(|e| match e {
        dbus::ConnectError::Unavailable(_) => Answer::unavailable(),
        dbus::ConnectError::Timeout => Answer::timeout(),
        dbus::ConnectError::Failed(why) => Answer::error(why),
    })
}

/// A failed call that ends a probe.
fn call_answer(error: &dbus::CallError) -> Answer {
    match error {
        dbus::CallError::Timeout => Answer::timeout(),
        other => Answer::error(other.to_string()),
    }
}

fn ask_trawl(env: &LiveEnv) -> Answer {
    let mut bus = match open_bus(env) {
        Ok(bus) => bus,
        Err(answer) => return answer,
    };
    let call = dbus::Call {
        destination: "org.regolith.Trawl",
        path: "/org/regolith/Trawl",
        interface: "org.regolith.trawl1",
        member: "Query",
        args: &[""],
    };
    match bus.call(&call, DBUS_TIMEOUT) {
        Ok(body) => match body.first().and_then(dbus::Value::as_str) {
            Some(text) => Answer::ok(Value::String(text.to_owned())),
            None => Answer::error("Query returned no string"),
        },
        Err(e) => call_answer(&e),
    }
}

/// A call to the bus daemon with one string argument.
fn bus_call<'a>(member: &'a str, args: &'a [&'a str]) -> dbus::Call<'a> {
    dbus::Call {
        destination: dbus::BUS_NAME,
        path: dbus::BUS_PATH,
        interface: dbus::BUS_NAME,
        member,
        args,
    }
}

/// The owner of a name: `None` when it has none.
fn name_owner(bus: &mut dbus::Connection, name: &str) -> Result<Option<String>, Answer> {
    match bus.call(&bus_call("GetNameOwner", &[name]), DBUS_TIMEOUT) {
        Ok(body) => Ok(body
            .first()
            .and_then(dbus::Value::as_str)
            .map(str::to_owned)),
        Err(e) if e.is("org.freedesktop.DBus.Error.NameHasNoOwner") => Ok(None),
        Err(e) => Err(call_answer(&e)),
    }
}

fn ask_bus(env: &LiveEnv) -> [Answer; 2] {
    let mut bus = match open_bus(env) {
        Ok(bus) => bus,
        Err(answer) => return [answer.clone(), answer],
    };
    let notifications = ask_notifications(&mut bus).unwrap_or_else(|a| a);
    let portal = ask_portal(&mut bus).unwrap_or_else(|a| a);
    [notifications, portal]
}

fn ask_notifications(bus: &mut dbus::Connection) -> Result<Answer, Answer> {
    let owner = name_owner(bus, NOTIFICATIONS)?;
    let names = if owner.is_some() {
        match bus.call(
            &bus_call("ListQueuedOwners", &[NOTIFICATIONS]),
            DBUS_TIMEOUT,
        ) {
            Ok(body) => body
                .first()
                .and_then(dbus::Value::as_strings)
                .ok_or_else(|| Answer::error("ListQueuedOwners returned no list"))?,
            Err(e) if e.is("org.freedesktop.DBus.Error.NameHasNoOwner") => Vec::new(),
            Err(e) => return Err(call_answer(&e)),
        }
    } else {
        Vec::new()
    };
    let mut queue = Vec::new();
    for name in names {
        let pid = match bus.call(
            &bus_call("GetConnectionUnixProcessID", &[&name]),
            DBUS_TIMEOUT,
        ) {
            Ok(body) => body.first().and_then(dbus::Value::as_u32),
            Err(dbus::CallError::Failed(why)) => return Err(Answer::error(why)),
            Err(_) => None,
        };
        let info = dbus::Call {
            destination: &name,
            path: "/org/freedesktop/Notifications",
            interface: NOTIFICATIONS,
            member: "GetServerInformation",
            args: &[],
        };
        let server = match bus.call(&info, DBUS_TIMEOUT) {
            Ok(body) => {
                let parts: Option<Vec<String>> =
                    body.iter().map(|v| v.as_str().map(str::to_owned)).collect();
                parts.filter(|p| p.len() == 4)
            }
            Err(dbus::CallError::Failed(why)) => return Err(Answer::error(why)),
            Err(_) => None,
        };
        queue.push(json!({ "name": name, "pid": pid, "server": server }));
    }
    Ok(Answer::ok(json!({ "owner": owner, "queue": queue })))
}

/// The interface names an introspection document declares, sorted.
pub fn interface_names(xml: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut rest = xml;
    while let Some(at) = rest.find("<interface") {
        rest = &rest[at + "<interface".len()..];
        let Some(end) = rest.find('>') else {
            break;
        };
        let tag = &rest[..end];
        if !tag.starts_with(|c: char| c.is_ascii_whitespace() || c == '>') && !tag.is_empty() {
            continue;
        }
        if let Some(name) = attribute(tag, "name") {
            names.push(name);
        }
    }
    names.sort_unstable();
    names.dedup();
    names
}

/// An attribute's value inside a tag.
fn attribute(tag: &str, name: &str) -> Option<String> {
    let mut rest = tag;
    while let Some(at) = rest.find(name) {
        let before_ok = at == 0 || rest[..at].ends_with(|c: char| c.is_ascii_whitespace());
        let after = rest[at + name.len()..].trim_start();
        rest = &rest[at + name.len()..];
        let Some(value) = after.strip_prefix('=') else {
            continue;
        };
        if !before_ok {
            continue;
        }
        let value = value.trim_start();
        let quote = value.chars().next()?;
        if quote != '"' && quote != '\'' {
            return None;
        }
        let body = &value[1..];
        return body.find(quote).map(|end| body[..end].to_owned());
    }
    None
}

fn ask_portal(bus: &mut dbus::Connection) -> Result<Answer, Answer> {
    let owner = name_owner(bus, PORTAL)?;
    let activatable = match bus.call(&bus_call("ListActivatableNames", &[]), DBUS_TIMEOUT) {
        Ok(body) => body
            .first()
            .and_then(dbus::Value::as_strings)
            .is_some_and(|names| names.iter().any(|n| n == PORTAL)),
        Err(e) => return Err(call_answer(&e)),
    };
    let introspect = dbus::Call {
        destination: PORTAL,
        path: PORTAL_PATH,
        interface: "org.freedesktop.DBus.Introspectable",
        member: "Introspect",
        args: &[],
    };
    let interfaces = match bus.call(&introspect, DBUS_TIMEOUT) {
        Ok(body) => body
            .first()
            .and_then(dbus::Value::as_str)
            .map(|xml| json!(interface_names(xml)))
            .unwrap_or(Value::Null),
        Err(dbus::CallError::Failed(why)) => return Err(Answer::error(why)),
        Err(_) => Value::Null,
    };
    let version = dbus::Call {
        destination: PORTAL,
        path: PORTAL_PATH,
        interface: PROPERTIES,
        member: "Get",
        args: &["org.freedesktop.portal.Settings", "version"],
    };
    let settings_version = match bus.call(&version, DBUS_TIMEOUT) {
        Ok(body) => body
            .first()
            .map(|v| v.unwrap_variant().to_json())
            .unwrap_or(Value::Null),
        Err(dbus::CallError::Failed(why)) => return Err(Answer::error(why)),
        Err(_) => Value::Null,
    };
    let read = dbus::Call {
        destination: PORTAL,
        path: PORTAL_PATH,
        interface: "org.freedesktop.portal.Settings",
        member: "ReadOne",
        args: &["org.freedesktop.appearance", "color-scheme"],
    };
    let color_scheme = match bus.call(&read, DBUS_TIMEOUT) {
        Ok(body) => json!({ "value": body.first().map(|v| v.unwrap_variant().to_json()) }),
        Err(dbus::CallError::Remote { name, message }) => {
            json!({ "error": { "name": name, "message": message } })
        }
        Err(dbus::CallError::Timeout) => json!({ "timeout": true }),
        Err(dbus::CallError::Failed(why)) => return Err(Answer::error(why)),
    };
    Ok(Answer::ok(json!({
        "owner": owner,
        "activatable": activatable,
        "interfaces": interfaces,
        "settings_version": settings_version,
        "color_scheme": color_scheme,
    })))
}

fn ask_systemd(env: &LiveEnv) -> [Answer; 2] {
    let mut bus = match open_bus(env) {
        Ok(bus) => bus,
        Err(answer) => return [answer.clone(), answer],
    };
    let units = ask_units(&mut bus).unwrap_or_else(|a| a);
    let get = dbus::Call {
        destination: SYSTEMD,
        path: SYSTEMD_PATH,
        interface: PROPERTIES,
        member: "Get",
        args: &[SYSTEMD_MANAGER, "Environment"],
    };
    let environment = match bus.call(&get, DBUS_TIMEOUT) {
        Ok(body) => match body.first().and_then(|v| v.unwrap_variant().as_strings()) {
            Some(list) => Answer::ok(json!(list)),
            None => Answer::error("Environment is not a list of strings"),
        },
        Err(e) => call_answer(&e),
    };
    [units, environment]
}

fn ask_units(bus: &mut dbus::Connection) -> Result<Answer, Answer> {
    let mut entries = Vec::new();
    for unit in UNITS {
        let get_unit = dbus::Call {
            destination: SYSTEMD,
            path: SYSTEMD_PATH,
            interface: SYSTEMD_MANAGER,
            member: "GetUnit",
            args: &[unit],
        };
        let path = match bus.call(&get_unit, DBUS_TIMEOUT) {
            Ok(body) => body
                .first()
                .and_then(dbus::Value::as_str)
                .map(str::to_owned)
                .ok_or_else(|| Answer::error("GetUnit returned no object path"))?,
            // A unit the manager has not loaded is not running.
            Err(e) if e.is("org.freedesktop.systemd1.NoSuchUnit") => {
                entries.push(json!({
                    "unit": unit,
                    "load_state": null,
                    "active_state": "inactive",
                    "sub_state": "dead",
                    "result": null,
                    "n_restarts": null,
                }));
                continue;
            }
            Err(e) => return Err(call_answer(&e)),
        };
        let mut property = |interface: &str, name: &str| -> Result<Value, Answer> {
            let get = dbus::Call {
                destination: SYSTEMD,
                path: &path,
                interface: PROPERTIES,
                member: "Get",
                args: &[interface, name],
            };
            match bus.call(&get, DBUS_TIMEOUT) {
                Ok(body) => Ok(body
                    .first()
                    .map(|v| v.unwrap_variant().to_json())
                    .unwrap_or(Value::Null)),
                Err(dbus::CallError::Remote { .. }) => Ok(Value::Null),
                Err(e) => Err(call_answer(&e)),
            }
        };
        let unit_iface = "org.freedesktop.systemd1.Unit";
        let service = "org.freedesktop.systemd1.Service";
        entries.push(json!({
            "unit": unit,
            "load_state": property(unit_iface, "LoadState")?,
            "active_state": property(unit_iface, "ActiveState")?,
            "sub_state": property(unit_iface, "SubState")?,
            "result": property(service, "Result")?,
            "n_restarts": property(service, "NRestarts")?,
        }));
    }
    Ok(Answer::ok(Value::Array(entries)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_socket_variable_order() {
        let env = |sway: Option<&str>, i3: Option<&str>| LiveEnv {
            swaysock: sway.map(OsString::from),
            i3sock: i3.map(OsString::from),
            ..LiveEnv::default()
        };
        assert_eq!(
            env(Some("/s"), Some("/i")).wm_socket(),
            Some(PathBuf::from("/s"))
        );
        assert_eq!(
            env(Some(""), Some("/i")).wm_socket(),
            Some(PathBuf::from("/i"))
        );
        assert_eq!(env(None, Some("/i")).wm_socket(), Some(PathBuf::from("/i")));
        assert_eq!(env(None, Some("")).wm_socket(), None);
    }

    #[test]
    fn no_session_means_every_probe_but_the_bus_and_journal_is_unavailable() {
        let dir = crate::testutil::TempTree::new();
        let env = LiveEnv {
            i3sock: Some(dir.path("missing.sock").into_os_string()),
            runtime_dir: Some(dir.root().as_os_str().to_owned()),
            ..LiveEnv::default()
        };
        let probes = Probes::live(env, None, false);
        assert!(!probes.has_session_data());
        assert_eq!(probes.source(), None);
        let recording = probes.record();
        assert_eq!(recording.session, None);
        assert_eq!(recording.recorded_at, None);
        for name in ALL {
            // The session variables and the kernel need no session.
            if name == SESSION_ENVIRONMENT || name == SYSTEM_UNAME {
                continue;
            }
            assert_eq!(recording.probes[name].status, Status::Unavailable, "{name}");
        }
        assert_eq!(
            recording.probes[SESSION_ENVIRONMENT].data(),
            Some(&json!({ "XDG_SESSION_TYPE": null, "DESKTOP_SESSION": null }))
        );
        let doc = recording.to_json();
        assert_eq!(doc["schema_version"], 1);
        assert_eq!(doc["session"], Value::Null);
        assert_eq!(doc["probes"]["journal"]["status"], "unavailable");
        assert_eq!(doc["probes"]["journal"]["error"], Value::Null);
        assert_eq!(doc["recorded_at"], Value::Null);
    }

    #[test]
    fn the_session_variables_and_the_kernel_identity() {
        let env = LiveEnv {
            session_type: Some("wayland".into()),
            ..LiveEnv::default()
        };
        let probes = Probes::live(env, None, false);
        assert_eq!(
            probes.data(SESSION_ENVIRONMENT),
            Some(&json!({ "XDG_SESSION_TYPE": "wayland", "DESKTOP_SESSION": null }))
        );
        let dir = crate::testutil::TempTree::new();
        dir.file("/ostype", "Linux\n")
            .file("/hostname", "box.example.org\n")
            .file("/osrelease", "6.12.0-21-generic\n")
            .file(
                "/version",
                "#1 SMP PREEMPT_DYNAMIC Tue Nov 11 10:22:41 UTC 2026\n",
            )
            .file("/arch", "x86_64\n\n");
        assert_eq!(
            uname(dir.root()).data(),
            Some(&json!({
                "sysname": "Linux",
                "nodename": "box.example.org",
                "release": "6.12.0-21-generic",
                "version": "#1 SMP PREEMPT_DYNAMIC Tue Nov 11 10:22:41 UTC 2026",
                "machine": "x86_64\n",
            }))
        );
        std::fs::remove_file(dir.path("/arch")).unwrap();
        assert_eq!(uname(dir.root()).status, Status::Error);
        // Under another root nothing is asked.
        assert_eq!(
            Probes::off().answer(SYSTEM_UNAME).status,
            Status::Unavailable
        );
    }

    #[test]
    fn interface_names_from_introspection() {
        let xml = r#"<!DOCTYPE node PUBLIC "-//freedesktop//DTD D-BUS Object Introspection 1.0//EN" "x">
<node>
 <interface name="org.freedesktop.portal.Settings"><method name="ReadOne"/></interface>
 <interface name='org.freedesktop.portal.FileChooser'></interface>
 <interfaces name="not.this"/>
 <interface name="org.freedesktop.DBus.Peer"/>
 <node name="child"/>
</node>"#;
        assert_eq!(
            interface_names(xml),
            [
                "org.freedesktop.DBus.Peer",
                "org.freedesktop.portal.FileChooser",
                "org.freedesktop.portal.Settings"
            ]
        );
    }

    #[test]
    fn replayed_probes_and_missing_ones() {
        let mut probes = BTreeMap::new();
        probes.insert(WM_OUTPUTS.to_owned(), Answer::ok(json!([])));
        probes.insert(BUS_PORTAL.to_owned(), Answer::timeout());
        let replay = Probes::replay(Recording {
            session: Some(Session::Sway),
            socket: None,
            recorded_at: None,
            probes,
        });
        assert!(replay.has_session_data());
        assert_eq!(replay.source(), Some(Source::Snapshot));
        assert_eq!(replay.data(WM_OUTPUTS), Some(&json!([])));
        assert_eq!(replay.answer(BUS_PORTAL).status, Status::Timeout);
        assert_eq!(replay.data(BUS_PORTAL), None);
        assert_eq!(replay.answer(JOURNAL).status, Status::Unavailable);
        let off = Probes::off();
        assert!(!off.has_session_data());
        assert_eq!(off.session(), None);
    }
}
