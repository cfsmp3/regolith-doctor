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
//! session bus ([`dbus`]), the X11 core protocol and its RANDR extension
//! ([`x11`]); the journal
//! is the output of the one program the doctor may start ([`journal`]).
//! They are gathered lazily, a group at a time, the first time a check
//! asks, so that a run that needs no session fact asks nothing.
//! [`snapshot`] saves every answer in one document and loads it back.
//! [`view`] reads the answers into the shapes the checks and the `live`
//! command share.

pub mod action;
pub mod dbus;
#[cfg(test)]
pub(crate) mod fake;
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
/// How long the portal's Settings read may wait when it is asked again
/// after a timeout: right after login the portal may still be starting its
/// backends, which D-Bus activation gives 25 s.
#[cfg(not(test))]
const PORTAL_RETRY_TIMEOUT: Duration = Duration::from_secs(20);
#[cfg(test)]
const PORTAL_RETRY_TIMEOUT: Duration = Duration::from_millis(500);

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
/// The X11 screen's size and its RANDR monitors (i3).
pub const X11_SCREEN: &str = "x11.screen";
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
pub const ALL: [&str; 17] = [
    WM_VERSION,
    WM_OUTPUTS,
    WM_WORKSPACES,
    WM_BAR_IDS,
    WM_BARS,
    WM_CONFIG,
    WM_BINDING_STATE,
    X11_RESOURCES,
    X11_SCREEN,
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
        Probes::live_reading(env, home, journal.then(|| PathBuf::from(journal::PROGRAM)))
    }

    /// [`Probes::live`], reading the journal with `journal`, when set.
    fn live_reading(env: LiveEnv, home: Option<PathBuf>, journal: Option<PathBuf>) -> Probes {
        Probes {
            mode: Mode::Live(Box::new(Live {
                env,
                home,
                journal,
                version: OnceLock::new(),
                wm: OnceLock::new(),
                resources: OnceLock::new(),
                screen: OnceLock::new(),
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
    /// The journal reader, when the journal is read.
    journal: Option<PathBuf>,
    version: OnceLock<Version>,
    wm: OnceLock<BTreeMap<&'static str, Answer>>,
    resources: OnceLock<[Answer; 2]>,
    screen: OnceLock<Answer>,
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
            X11_SCREEN => self
                .screen
                .get_or_init(|| ask_screen(&self.env, self.home.as_deref(), self.version())),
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
                let Some(program) = &self.journal else {
                    return Answer::unavailable();
                };
                match journal::read(
                    program,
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
        let connection = match self.connection.take() {
            Some(connection) => connection,
            None => match ipc::Connection::connect(self.path) {
                Ok(connection) => connection,
                Err(e) => return ipc_answer(e),
            },
        };
        let connection = self.connection.insert(connection);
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

/// The display to ask (`DISPLAY`) and the authority file's contents
/// (`XAUTHORITY`, else the home's `.Xauthority`), when it can be read.
fn x11_display<'a>(env: &'a LiveEnv, home: Option<&Path>) -> Option<(&'a str, Option<Vec<u8>>)> {
    let display = env.display.as_ref().and_then(|d| d.to_str())?;
    let authority = env
        .xauthority
        .as_ref()
        .filter(|a| !a.is_empty())
        .map(PathBuf::from)
        .or_else(|| home.map(|h| h.join(".Xauthority")))
        .and_then(|path| std::fs::read(path).ok());
    Some((display, authority))
}

/// An X11 failure as an answer.
fn x11_answer(error: x11::X11Error) -> Answer {
    match error {
        x11::X11Error::Unavailable(_) => Answer::unavailable(),
        x11::X11Error::Timeout => Answer::timeout(),
        x11::X11Error::Failed(why) => Answer::error(why),
    }
}

fn ask_x11(env: &LiveEnv, home: Option<&Path>) -> Answer {
    let Some((display, authority)) = x11_display(env, home) else {
        return Answer::unavailable();
    };
    match x11::resource_manager(display, authority.as_deref(), X11_TIMEOUT) {
        Ok(Some(bytes)) => Answer::ok(Value::String(String::from_utf8_lossy(&bytes).into_owned())),
        Ok(None) => Answer::ok(Value::Null),
        Err(e) => x11_answer(e),
    }
}

/// The X11 screen and its monitors, asked in the i3 session only.
fn ask_screen(env: &LiveEnv, home: Option<&Path>, version: &Version) -> Answer {
    if version.session != Some(Session::I3) {
        return Answer::unavailable();
    }
    let Some((display, authority)) = x11_display(env, home) else {
        return Answer::unavailable();
    };
    match x11::screen(display, authority.as_deref(), X11_TIMEOUT) {
        Ok(screen) => Answer::ok(serde_json::to_value(screen).unwrap_or(Value::Null)),
        Err(e) => x11_answer(e),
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
    let mut color_scheme = bus.call(&read, DBUS_TIMEOUT);
    if matches!(color_scheme, Err(dbus::CallError::Timeout)) {
        color_scheme = bus.call(&read, PORTAL_RETRY_TIMEOUT);
    }
    let color_scheme = match color_scheme {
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
    fn interface_names_skip_what_they_cannot_read() {
        // A name attribute after another attribute that contains "name";
        // a tag without a name; an attribute that only ends in "name"; an
        // unquoted value; a tag that never closes.
        let xml = r#"<interface namespace="x" name="c"><interface xname="d"/><interface name=e/><interface><interface name="f""#;
        assert_eq!(interface_names(xml), ["c"]);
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

    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Instant;

    use super::dbus::Message;
    use super::fake::{self, Body, Out, X};

    const NO_OWNER: &str = "org.freedesktop.DBus.Error.NameHasNoOwner";

    /// A change to the stand-in bus's replies.
    type Change = Box<dyn Fn(&Message) -> Option<Vec<Out>> + Send + Sync>;

    /// The replies of a sway 1.11 session; i3 when `sway` is false.
    fn wm_reply(sway: bool, kind: u32, payload: &[u8]) -> Option<Vec<u8>> {
        Some(match kind {
            ipc::GET_VERSION if sway => br#"{"variant":"sway","human_readable":"1.11"}"#.to_vec(),
            ipc::GET_VERSION => br#"{"major":4,"minor":25,"human_readable":"4.25"}"#.to_vec(),
            ipc::GET_OUTPUTS => br#"[{"name":"eDP-1"}]"#.to_vec(),
            ipc::GET_WORKSPACES => br#"[{"num":1}]"#.to_vec(),
            ipc::GET_CONFIG => br#"{"config":"bar {}"}"#.to_vec(),
            ipc::GET_BINDING_STATE => br#"{"name":"default"}"#.to_vec(),
            _ if payload.is_empty() && sway => br#"["bar-0","bar-1"]"#.to_vec(),
            _ if payload.is_empty() => b"[]".to_vec(),
            _ => format!(r#"{{"id":"{}"}}"#, String::from_utf8_lossy(payload)).into_bytes(),
        })
    }

    /// The replies of a session bus with a notification daemon queued
    /// behind another, a portal that is activatable but not running, and
    /// the compositor unit failed. `info` counts the server information
    /// calls: the first daemon answers it, the second does not in full.
    fn bus_reply(call: &Message, info: &AtomicUsize) -> Vec<Out> {
        let ok = |body: Body| vec![Out::Return(body)];
        match (fake::member(call), fake::arg(call, 0), fake::arg(call, 1)) {
            ("Query", ..) => ok(Body::new().s("*.background: #1d1f21\n")),
            ("GetNameOwner", NOTIFICATIONS, _) => ok(Body::new().s(":1.7")),
            ("GetNameOwner", ..) => vec![Out::Error(NO_OWNER, "no owner")],
            ("ListQueuedOwners", ..) => ok(Body::new().strings(&[":1.7", ":1.9", ":1.11"])),
            ("GetConnectionUnixProcessID", ":1.7", _) => ok(Body::new().u(4242)),
            ("GetConnectionUnixProcessID", ..) => vec![Out::Error(NO_OWNER, "gone")],
            ("GetServerInformation", ..) => match info.fetch_add(1, Ordering::Relaxed) {
                0 => ok(Body::new().s("mako").s("emersion").s("1.9").s("1.2")),
                1 => ok(Body::new().s("dunst")),
                _ => vec![Out::Error("org.freedesktop.DBus.Error.UnknownMethod", "no")],
            },
            ("ListActivatableNames", ..) => ok(Body::new().strings(&["org.example.Other", PORTAL])),
            ("Introspect", ..) => ok(Body::new()
                .s(r#"<node><interface name="org.freedesktop.portal.Settings"/></node>"#)),
            ("Get", "org.freedesktop.portal.Settings", _) => ok(Body::new().variant_u(2, 0)),
            ("ReadOne", ..) => ok(Body::new().variant_u(1, 1)),
            ("GetUnit", ..) => ok(Body::new().o("/org/freedesktop/systemd1/unit/picom")),
            ("Get", SYSTEMD_MANAGER, _) => ok(Body::new().variant_strings(&["DISPLAY=:0"])),
            ("Get", _, "LoadState") => ok(Body::new().variant_s("loaded")),
            ("Get", _, "ActiveState" | "SubState") => ok(Body::new().variant_s("failed")),
            ("Get", _, "NRestarts") => ok(Body::new().variant_u(3, 0)),
            _ => vec![Out::Error(
                "org.freedesktop.DBus.Error.UnknownProperty",
                "no such property",
            )],
        }
    }

    /// A bus answering as [`bus_reply`] does, except for the calls
    /// `change` answers; and the environment that names it.
    fn bus_with(
        change: impl Fn(&Message) -> Option<Vec<Out>> + Send + Sync + 'static,
    ) -> (crate::testutil::TempTree, LiveEnv) {
        let info = Arc::new(AtomicUsize::new(0));
        let (dir, _) =
            fake::bus(move |call| change(call).unwrap_or_else(|| bus_reply(call, &info)));
        let env = LiveEnv {
            bus_address: Some(fake::address_variable(&dir)),
            ..LiveEnv::default()
        };
        (dir, env)
    }

    /// A change to one member's reply.
    fn on(
        member: &'static str,
        out: Vec<Out>,
    ) -> impl Fn(&Message) -> Option<Vec<Out>> + Send + Sync + 'static {
        move |call| (fake::member(call) == member).then(|| out.clone())
    }

    /// An authority file with the cookie of display `number`.
    fn authority(number: u32) -> Vec<u8> {
        let mut out = 256u16.to_be_bytes().to_vec();
        let number = number.to_string();
        for field in [
            &b"box"[..],
            number.as_bytes(),
            b"MIT-MAGIC-COOKIE-1",
            b"0123456789abcdef",
        ] {
            out.extend_from_slice(&(field.len() as u16).to_be_bytes());
            out.extend_from_slice(field);
        }
        out
    }

    #[test]
    fn a_live_sway_session_answers_every_probe() {
        let (_wm, socket) = fake::wm(|kind, payload| wm_reply(true, kind, payload));
        let (_bus, bus_env) = bus_with(|_| None);
        let env = LiveEnv {
            swaysock: Some(socket.clone().into_os_string()),
            ..bus_env
        };
        let probes = Probes::live(env.clone(), None, false);
        assert_eq!(format!("{probes:?}"), "Probes(live)");
        assert_eq!(probes.env(), Some(&env));
        assert!(probes.has_session_data());
        assert_eq!(probes.source(), Some(Source::Live));
        assert_eq!(probes.session(), Some(Session::Sway));
        assert_eq!(probes.socket(), socket.to_str());
        assert_eq!(probes.answer("no.such.probe").status, Status::Unavailable);
        let recording = probes.record();
        let data = |name: &str| recording.probes[name].data().cloned();
        assert_eq!(data(WM_VERSION).unwrap()["variant"], "sway");
        assert_eq!(data(WM_OUTPUTS), Some(json!([{ "name": "eDP-1" }])));
        assert_eq!(data(WM_WORKSPACES), Some(json!([{ "num": 1 }])));
        assert_eq!(data(WM_CONFIG), Some(json!({ "config": "bar {}" })));
        assert_eq!(data(WM_BINDING_STATE), Some(json!({ "name": "default" })));
        assert_eq!(data(WM_BAR_IDS), Some(json!(["bar-0", "bar-1"])));
        assert_eq!(
            data(WM_BARS),
            Some(json!({ "bar-0": { "id": "bar-0" }, "bar-1": { "id": "bar-1" } }))
        );
        // sway's resources come from the resource daemon, not the X server.
        assert_eq!(
            data(TRAWL_RESOURCES),
            Some(json!("*.background: #1d1f21\n"))
        );
        assert_eq!(recording.probes[X11_RESOURCES].status, Status::Unavailable);
        assert_eq!(
            data(BUS_NOTIFICATIONS),
            Some(json!({
                "owner": ":1.7",
                "queue": [
                    { "name": ":1.7", "pid": 4242, "server": ["mako", "emersion", "1.9", "1.2"] },
                    { "name": ":1.9", "pid": null, "server": null },
                    { "name": ":1.11", "pid": null, "server": null },
                ],
            }))
        );
        assert_eq!(
            data(BUS_PORTAL),
            Some(json!({
                "owner": null,
                "activatable": true,
                "interfaces": ["org.freedesktop.portal.Settings"],
                "settings_version": 2,
                "color_scheme": { "value": 1 },
            }))
        );
        assert_eq!(
            data(SYSTEMD_UNITS),
            Some(json!([{
                "unit": COMPOSITOR_UNIT,
                "load_state": "loaded",
                "active_state": "failed",
                "sub_state": "failed",
                "result": null,
                "n_restarts": 3,
            }]))
        );
        assert_eq!(data(SYSTEMD_ENVIRONMENT), Some(json!(["DISPLAY=:0"])));
        // The journal is read only when asked for.
        assert_eq!(recording.probes[JOURNAL].status, Status::Unavailable);
    }

    #[test]
    fn a_live_i3_session_reads_its_resources_from_the_x_server() {
        let (_wm, socket) = fake::wm(|kind, payload| wm_reply(false, kind, payload));
        let number = fake::x_server(X::Property(Some(b"Xft.dpi:\t96\n")));
        let home = crate::testutil::TempTree::new();
        home.file("/.Xauthority", authority(number));
        let env = LiveEnv {
            i3sock: Some(socket.into_os_string()),
            display: Some(format!(":{number}").into()),
            xauthority: Some("".into()),
            ..LiveEnv::default()
        };
        let probes = Probes::live(env, Some(home.root().to_owned()), false);
        assert_eq!(probes.session(), Some(Session::I3));
        assert_eq!(probes.data(WM_BAR_IDS), Some(&json!([])));
        assert_eq!(probes.data(WM_BARS), Some(&json!({})));
        assert_eq!(probes.data(X11_RESOURCES), Some(&json!("Xft.dpi:\t96\n")));
        assert_eq!(probes.answer(TRAWL_RESOURCES).status, Status::Unavailable);
    }

    #[test]
    fn the_screen_is_asked_in_the_i3_session_only() {
        use super::x11::tests::{FakeMonitor, FakeScreen};
        const SCREEN: FakeScreen = FakeScreen {
            size: [1920, 1080, 508, 286],
            randr: Some((1, 6)),
            monitors: &[FakeMonitor {
                name: "screen",
                primary: false,
                automatic: true,
                rect: (0, 0, 1920, 1080),
                mm: (508, 286),
                outputs: 1,
            }],
            fail: None,
        };
        let i3 = |mode: X| {
            let (wm, socket) = fake::wm(|kind, payload| wm_reply(false, kind, payload));
            let number = fake::x_server(mode);
            let dir = crate::testutil::TempTree::new();
            dir.file("/auth", authority(number));
            let env = LiveEnv {
                i3sock: Some(socket.into_os_string()),
                display: Some(format!(":{number}").into()),
                xauthority: Some(dir.path("/auth").into_os_string()),
                ..LiveEnv::default()
            };
            (wm, dir, Probes::live(env, None, false))
        };
        let (_wm, _dir, probes) = i3(X::Screen(SCREEN));
        let recording = probes.record();
        assert_eq!(
            recording.probes[X11_SCREEN].data(),
            Some(&json!({
                "width": 1920, "height": 1080, "width_mm": 508, "height_mm": 286,
                "randr": "1.6",
                "monitors": [{ "name": "screen", "primary": false, "automatic": true,
                    "x": 0, "y": 0, "width": 1920, "height": 1080,
                    "width_mm": 508, "height_mm": 286 }],
            }))
        );
        // The snapshot lists it right after the resources.
        let doc = recording.to_json();
        let names: Vec<&String> = doc["probes"].as_object().unwrap().keys().collect();
        assert!(names.iter().any(|n| *n == X11_SCREEN));
        assert_eq!(
            ALL[ALL.iter().position(|n| *n == X11_RESOURCES).unwrap() + 1],
            X11_SCREEN
        );
        let (_wm, _dir, probes) = i3(X::Close);
        assert_eq!(
            probes.answer(X11_SCREEN),
            &Answer::error("the X server closed the connection")
        );
        // sway, and no session at all, never ask the X server.
        let (_wm, socket) = fake::wm(|kind, payload| wm_reply(true, kind, payload));
        let number = fake::x_server(X::Screen(SCREEN));
        let env = LiveEnv {
            swaysock: Some(socket.into_os_string()),
            display: Some(format!(":{number}").into()),
            ..LiveEnv::default()
        };
        assert_eq!(
            Probes::live(env.clone(), None, false).answer(X11_SCREEN),
            &Answer::unavailable()
        );
        let alone = LiveEnv {
            swaysock: None,
            ..env
        };
        assert_eq!(
            Probes::live(alone, None, false).answer(X11_SCREEN),
            &Answer::unavailable()
        );
        // Without DISPLAY there is nothing to ask.
        let i3_version = Version {
            session: Some(Session::I3),
            socket: None,
            answer: Answer::unavailable(),
        };
        assert_eq!(
            ask_screen(&LiveEnv::default(), None, &i3_version),
            Answer::unavailable()
        );
    }

    #[test]
    fn the_x_server_without_the_property_a_display_or_a_working_server() {
        let i3 = Version {
            session: Some(Session::I3),
            socket: None,
            answer: Answer::unavailable(),
        };
        let x = |mode: Option<X>| {
            let dir = crate::testutil::TempTree::new();
            let display = match mode {
                Some(mode) => fake::x_server(mode),
                // No server listens on this display.
                None => 39999,
            };
            dir.file("/auth", authority(display));
            let env = LiveEnv {
                display: Some(format!(":{display}").into()),
                xauthority: Some(dir.path("/auth").into_os_string()),
                ..LiveEnv::default()
            };
            let [x11, trawl] = ask_resources(&env, None, &i3);
            assert_eq!(trawl.status, Status::Unavailable);
            x11
        };
        assert_eq!(x(Some(X::Property(None))), Answer::ok(Value::Null));
        assert_eq!(
            x(Some(X::Close)),
            Answer::error("the X server closed the connection")
        );
        assert_eq!(x(None), Answer::unavailable());
        let started = Instant::now();
        assert_eq!(x(Some(X::Silent)), Answer::timeout());
        assert!(started.elapsed() >= X11_TIMEOUT);
        // Without DISPLAY nothing is asked, and without a session neither
        // resource is.
        assert_eq!(
            ask_resources(&LiveEnv::default(), None, &i3),
            [Answer::unavailable(), Answer::unavailable()]
        );
        let none = Version {
            session: None,
            ..i3
        };
        assert_eq!(
            ask_resources(&LiveEnv::default(), None, &none),
            [Answer::unavailable(), Answer::unavailable()]
        );
    }

    #[test]
    fn a_window_manager_that_fails_its_version_is_no_session() {
        let (_wm, socket) = fake::wm(|_, _| None);
        let env = LiveEnv {
            i3sock: Some(socket.into_os_string()),
            ..LiveEnv::default()
        };
        let probes = Probes::live(env, None, false);
        assert_eq!(
            probes.answer(WM_VERSION),
            &Answer::error("the window manager closed the connection")
        );
        assert!(!probes.has_session_data());
        assert_eq!(probes.answer(WM_OUTPUTS).status, Status::Unavailable);
    }

    /// The window manager answers of a sway session whose replies `change`
    /// alters.
    fn wm_with(
        change: impl Fn(u32, &[u8]) -> Option<Option<Vec<u8>>> + Send + Sync + 'static,
    ) -> BTreeMap<&'static str, Answer> {
        let (_wm, socket) = fake::wm(move |kind, payload| {
            change(kind, payload).unwrap_or_else(|| wm_reply(true, kind, payload))
        });
        let version = Version {
            session: Some(Session::Sway),
            socket: Some(socket.to_string_lossy().into_owned()),
            answer: Answer::unavailable(),
        };
        ask_wm(&version)
    }

    #[test]
    fn bar_ids_that_are_not_strings_and_a_bar_that_fails() {
        let bar = |kind: u32, payload: &[u8]| -> Option<Option<Vec<u8>>> {
            (kind == ipc::GET_BAR_CONFIG && payload.is_empty()).then(|| Some(b"[1,2]".to_vec()))
        };
        let answers = wm_with(bar);
        assert_eq!(answers[WM_BAR_IDS].data(), Some(&json!([1, 2])));
        assert_eq!(
            answers[WM_BARS],
            Answer::error("the bar id list is not a list of strings")
        );
        // The second bar's request closes the connection: the bars answer
        // with that failure, and the ids still answer.
        let answers = wm_with(|kind, payload| {
            (kind == ipc::GET_BAR_CONFIG && payload == b"bar-1").then_some(None)
        });
        assert_eq!(answers[WM_BAR_IDS].data(), Some(&json!(["bar-0", "bar-1"])));
        let closed = Answer::error("the window manager closed the connection");
        assert_eq!(answers[WM_BARS], closed);
        // The id list fails: both answers carry its failure.
        let answers = wm_with(|kind, payload| {
            (kind == ipc::GET_BAR_CONFIG && payload.is_empty()).then_some(None)
        });
        assert_eq!(answers[WM_BAR_IDS], closed);
        assert_eq!(answers[WM_BARS], closed);
    }

    #[test]
    fn a_request_that_times_out_is_retried_on_a_new_connection() {
        let answers = wm_with(|kind, _| {
            (kind == ipc::GET_OUTPUTS).then(|| {
                std::thread::sleep(IPC_TIMEOUT + Duration::from_secs(1));
                None
            })
        });
        assert_eq!(answers[WM_OUTPUTS], Answer::timeout());
        assert_eq!(answers[WM_WORKSPACES].data(), Some(&json!([{ "num": 1 }])));
        assert_eq!(answers[WM_BAR_IDS].data(), Some(&json!(["bar-0", "bar-1"])));
    }

    #[test]
    fn a_window_manager_gone_after_its_version_and_no_session() {
        let dir = crate::testutil::TempTree::new();
        let gone = Version {
            session: Some(Session::I3),
            socket: Some(dir.path("gone.sock").to_string_lossy().into_owned()),
            answer: Answer::unavailable(),
        };
        let answers = ask_wm(&gone);
        assert_eq!(answers.len(), 6);
        assert!(answers.values().all(|a| a.status == Status::Unavailable));
        let none = Version {
            session: None,
            ..gone
        };
        assert!(ask_wm(&none).is_empty());
    }

    #[test]
    fn a_bus_that_refuses_or_never_answers_fails_every_bus_probe() {
        let (dir, _) = fake::refusing_bus();
        let env = LiveEnv {
            bus_address: Some(fake::address_variable(&dir)),
            ..LiveEnv::default()
        };
        let refused = Answer::error("authentication failed: REJECTED EXTERNAL");
        assert_eq!(ask_bus(&env), [refused.clone(), refused.clone()]);
        assert_eq!(ask_systemd(&env), [refused.clone(), refused.clone()]);
        assert_eq!(ask_trawl(&env), refused);
        let (dir, _) = fake::silent_bus();
        let env = LiveEnv {
            bus_address: Some(fake::address_variable(&dir)),
            ..LiveEnv::default()
        };
        assert_eq!(ask_bus(&env), [Answer::timeout(), Answer::timeout()]);
    }

    #[test]
    fn the_resource_daemon_without_a_string_with_an_error_and_silent() {
        let (_bus, env) = bus_with(on("Query", vec![Out::Return(Body::new().u(7))]));
        assert_eq!(ask_trawl(&env), Answer::error("Query returned no string"));
        let (_bus, env) = bus_with(on(
            "Query",
            vec![Out::Error(
                "org.freedesktop.DBus.Error.ServiceUnknown",
                "no trawl",
            )],
        ));
        assert_eq!(
            ask_trawl(&env),
            Answer::error("org.freedesktop.DBus.Error.ServiceUnknown: no trawl")
        );
        let (_bus, env) = bus_with(on("Query", Vec::new()));
        assert_eq!(ask_trawl(&env), Answer::timeout());
    }

    #[test]
    fn notification_queues_that_fail() {
        let notifications = |change: Change| {
            let (_bus, env) = bus_with(change);
            let [notifications, _] = ask_bus(&env);
            notifications
        };
        assert_eq!(
            notifications(Box::new(on(
                "ListQueuedOwners",
                vec![Out::Return(Body::new().s(":1.7"))]
            ))),
            Answer::error("ListQueuedOwners returned no list")
        );
        // The owner left between the two calls: an empty queue.
        assert_eq!(
            notifications(Box::new(on(
                "ListQueuedOwners",
                vec![Out::Error(NO_OWNER, "")]
            ))),
            Answer::ok(json!({ "owner": ":1.7", "queue": [] }))
        );
        assert_eq!(
            notifications(Box::new(on(
                "ListQueuedOwners",
                vec![Out::Error("org.freedesktop.DBus.Error.AccessDenied", "")]
            ))),
            Answer::error("org.freedesktop.DBus.Error.AccessDenied")
        );
        let closed = Answer::error("the bus closed the connection");
        for member in ["GetConnectionUnixProcessID", "GetServerInformation"] {
            assert_eq!(
                notifications(Box::new(on(member, vec![Out::HangUp]))),
                closed,
                "{member}"
            );
        }
        // Nobody owns the name: no queue is asked for.
        assert_eq!(
            notifications(Box::new(|call: &Message| {
                (fake::arg(call, 0) == NOTIFICATIONS).then(|| vec![Out::Error(NO_OWNER, "")])
            })),
            Answer::ok(json!({ "owner": null, "queue": [] }))
        );
        assert_eq!(
            notifications(Box::new(on(
                "GetNameOwner",
                vec![Out::Error(
                    "org.freedesktop.DBus.Error.AccessDenied",
                    "denied"
                )]
            ))),
            Answer::error("org.freedesktop.DBus.Error.AccessDenied: denied")
        );
    }

    #[test]
    fn portal_calls_that_fail() {
        let portal = |change: Change| {
            let (_bus, env) = bus_with(change);
            let [_, portal] = ask_bus(&env);
            portal
        };
        let denied = || {
            vec![Out::Error(
                "org.freedesktop.DBus.Error.AccessDenied",
                "denied",
            )]
        };
        let error = Answer::error("org.freedesktop.DBus.Error.AccessDenied: denied");
        let closed = Answer::error("the bus closed the connection");
        assert_eq!(
            portal(Box::new(on("ListActivatableNames", denied()))),
            error
        );
        for member in ["Introspect", "ReadOne"] {
            assert_eq!(
                portal(Box::new(on(member, vec![Out::HangUp]))),
                closed,
                "{member}"
            );
        }
        let get_version = |out: Vec<Out>| {
            move |call: &Message| {
                (fake::member(call) == "Get"
                    && fake::arg(call, 0) == "org.freedesktop.portal.Settings")
                    .then(|| out.clone())
            }
        };
        assert_eq!(portal(Box::new(get_version(vec![Out::HangUp]))), closed);
        // An error reply leaves that part out; the rest still answers.
        let answer = portal(Box::new(on("Introspect", denied())));
        assert_eq!(answer.data().unwrap()["interfaces"], Value::Null);
        let answer = portal(Box::new(get_version(denied())));
        assert_eq!(answer.data().unwrap()["settings_version"], Value::Null);
        let answer = portal(Box::new(on("ReadOne", denied())));
        assert_eq!(
            answer.data().unwrap()["color_scheme"],
            json!({ "error": { "name": "org.freedesktop.DBus.Error.AccessDenied", "message": "denied" } })
        );
        let answer = portal(Box::new(on("ReadOne", Vec::new())));
        assert_eq!(
            answer.data().unwrap()["color_scheme"],
            json!({ "timeout": true })
        );
        // A portal still starting right after login answers when asked
        // again.
        let asked = Arc::new(AtomicUsize::new(0));
        let late = move |call: &Message| {
            (fake::member(call) == "ReadOne" && asked.fetch_add(1, Ordering::Relaxed) == 0)
                .then(Vec::new)
        };
        let answer = portal(Box::new(late));
        assert_eq!(
            answer.data().unwrap()["color_scheme"],
            json!({ "value": 1 })
        );
    }

    #[test]
    fn user_units_that_are_not_loaded_or_fail() {
        let systemd = |change: Change| {
            let (_bus, env) = bus_with(change);
            ask_systemd(&env)
        };
        let [units, environment] = systemd(Box::new(on(
            "GetUnit",
            vec![Out::Error(
                "org.freedesktop.systemd1.NoSuchUnit",
                "not loaded",
            )],
        )));
        assert_eq!(
            units.data(),
            Some(&json!([{
                "unit": COMPOSITOR_UNIT,
                "load_state": null,
                "active_state": "inactive",
                "sub_state": "dead",
                "result": null,
                "n_restarts": null,
            }]))
        );
        assert_eq!(environment.data(), Some(&json!(["DISPLAY=:0"])));
        let [units, _] = systemd(Box::new(on("GetUnit", vec![Out::Return(Body::new().u(1))])));
        assert_eq!(units, Answer::error("GetUnit returned no object path"));
        let [units, _] = systemd(Box::new(on(
            "GetUnit",
            vec![Out::Error("org.freedesktop.DBus.Error.AccessDenied", "")],
        )));
        assert_eq!(
            units,
            Answer::error("org.freedesktop.DBus.Error.AccessDenied")
        );
        // The connection drops while the properties are read: the units
        // and the environment both fail.
        let [units, environment] = systemd(Box::new(|call: &Message| {
            (fake::arg(call, 1) == "SubState").then(|| vec![Out::HangUp])
        }));
        let closed = Answer::error("the bus closed the connection");
        assert_eq!((units, environment.status), (closed, Status::Error));
        let environment = |out: Vec<Out>| {
            let [_, environment] = systemd(Box::new(move |call: &Message| {
                (fake::arg(call, 1) == "Environment").then(|| out.clone())
            }));
            environment
        };
        assert_eq!(
            environment(vec![Out::Return(Body::new().variant_s("DISPLAY=:0"))]),
            Answer::error("Environment is not a list of strings")
        );
        assert_eq!(
            environment(vec![Out::Error(
                "org.freedesktop.DBus.Error.AccessDenied",
                "no"
            )]),
            Answer::error("org.freedesktop.DBus.Error.AccessDenied: no")
        );
    }

    #[test]
    fn the_journal_is_read_once_and_its_failures_are_answers() {
        let dir = crate::testutil::TempTree::new();
        let reader = |script: &str| {
            let journalctl = super::journal::tests::program(&dir, script);
            Probes::live_reading(LiveEnv::default(), None, Some(journalctl))
        };
        let probes = reader(r#"printf '{"MESSAGE":"picom crashed"}\n'"#);
        assert_eq!(
            probes.data(JOURNAL),
            Some(&json!([{ "MESSAGE": "picom crashed" }]))
        );
        let probes = reader("echo nothing like json");
        assert_eq!(
            probes.answer(JOURNAL),
            &Answer::error("line 1 is not a JSON object")
        );
        let probes = reader("exit 1");
        assert_eq!(probes.answer(JOURNAL), &Answer::unavailable());
        // The default reader is journalctl itself.
        let probes = Probes::live(LiveEnv::default(), None, true);
        assert!(matches!(
            &probes.mode,
            Mode::Live(live) if live.journal.as_deref() == Some(Path::new(journal::PROGRAM))
        ));
    }

    #[test]
    fn status_words_and_the_other_modes_debug_forms() {
        let words: Vec<&str> = [
            Status::Ok,
            Status::Unavailable,
            Status::Timeout,
            Status::Error,
        ]
        .into_iter()
        .map(Status::as_str)
        .collect();
        assert_eq!(words, ["ok", "unavailable", "timeout", "error"]);
        assert_eq!(format!("{:?}", Probes::default()), "Probes(off)");
        let replay = Probes::replay(Recording {
            session: None,
            socket: None,
            recorded_at: None,
            probes: BTreeMap::new(),
        });
        assert_eq!(format!("{replay:?}"), "Probes(snapshot)");
        assert_eq!(replay.env(), None);
        assert_eq!(replay.session(), None);
        assert_eq!(replay.socket(), None);
        // Without a socket variable no window manager is asked.
        let alone = Probes::live(LiveEnv::default(), None, false);
        assert_eq!(alone.session(), None);
        assert_eq!(alone.answer(WM_VERSION), &Answer::unavailable());
        assert_eq!(Probes::off().socket(), None);
    }
}
