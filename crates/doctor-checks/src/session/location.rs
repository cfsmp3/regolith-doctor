//! The location stack of each session: LOC-001 to LOC-004.
//!
//! One model, [`Model::read`], serves the four checks. It holds:
//!
//! - whether GeoClue is installed (`geoclue-2.0` on dpkg, `geoclue2` on
//!   rpm) and whether `/etc/systemd/system/geoclue.service` masks it;
//! - GeoClue's effective configuration: `/etc/geoclue/geoclue.conf`, then
//!   the `*.conf` files of `/etc/geoclue/conf.d` in byte order of their
//!   names, the last file that sets a key winning and a list replaced
//!   whole. A file that cannot be read or parsed counts as absent, so a
//!   broken main file leaves GeoClue's compiled defaults: no whitelist and
//!   every source enabled;
//! - the two markers in `/usr/libexec/geoclue`: `reallyfreegeoip` (this
//!   GeoClue has the `[ip]` source) and the retired Mozilla host (its
//!   built-in WiFi URL);
//! - per session, the agents that start: the demo agent from every
//!   autostart entry that starts and runs `/usr/libexec/geoclue-2.0/demos/agent`
//!   (the autostart model decides), and in sway the session agent, the
//!   user unit `regolith-geoclue-agent.service` when it is found, masked
//!   nowhere and wanted by `regolith-wayland.target`;
//! - per session, the Location switch and the accuracy cap, resolved by
//!   the GSettings model with the session's desktops, and the settings
//!   daemon plugins that ask for a position while the switch is on.

use std::collections::BTreeMap;
use std::path::PathBuf;

use doctor_core::fix::{Edit, FileEdit, Proposal, Repair};
use doctor_core::gsettings::{Origin, Settings, keyfile};
use doctor_core::gvariant::Value;
use doctor_core::installed::PackageSystem;
use doctor_core::registry::CheckRun;
use doctor_core::session::autostart::Item;
use doctor_core::session::desktop::{KeyFile, string_list, unescape};
use doctor_core::session::{Spec, join};
use doctor_core::{
    Area, Check, CheckError, CheckId, CheckInfo, Context, Evidence, FileKind, Finding, FixClass,
    FsError, Judged, RootFs, Session, Severity, dpkg, rpmdb,
};

use crate::power::units;

use super::compositor::hide;
use super::services::units::Resolver;
use super::{BOTH, World, at, finding, the_sessions};

/// GeoClue's main configuration file.
pub(crate) const MAIN: &str = "/etc/geoclue/geoclue.conf";
/// GeoClue's drop-in directory.
pub(crate) const CONF_D: &str = "/etc/geoclue/conf.d";
/// The GeoClue daemon, whose bytes carry the markers.
pub(crate) const BINARY: &str = "/usr/libexec/geoclue";
/// The administrator's mask of the system service.
pub(crate) const SYSTEM_MASK: &str = "/etc/systemd/system/geoclue.service";
/// The demo agent's program.
pub(crate) const DEMO_PROGRAM: &str = "/usr/libexec/geoclue-2.0/demos/agent";
/// The id the demo agent registers with.
pub(crate) const DEMO_ID: &str = "geoclue-demo-agent";
/// The id the sway session agent registers with.
pub(crate) const SESSION_AGENT_ID: &str = "gnome-shell";
/// The sway session agent's user unit.
pub(crate) const AGENT_UNIT: &str = "regolith-geoclue-agent.service";
/// The target whose wants link starts the session agent.
const AGENT_TARGET: &str = "regolith-wayland.target";
/// The marker of a GeoClue that has the `[ip]` source.
const IP_MARKER: &[u8] = b"reallyfreegeoip";
/// The retired Mozilla location service.
pub(crate) const RETIRED_HOST: &str = "location.services.mozilla.com";
/// The source sections every GeoClue knows, in report order.
const SOURCES: [&str; 7] = [
    "wifi",
    "3g",
    "cdma",
    "modem-gps",
    "network-nmea",
    "compass",
    "static-source",
];
/// The source section only a GeoClue with the marker knows.
const IP_SOURCE: &str = "ip";

const LOCATION: &str = "org.gnome.system.location";
const COLOR: &str = "org.gnome.settings-daemon.plugins.color";
const DATETIME: &str = "org.gnome.desktop.datetime";
const COLOR_TARGET: &str = "org.gnome.SettingsDaemon.Color.target";
const COLOR_COMPONENT: &str = "org.gnome.SettingsDaemon.Color";
const DATETIME_TARGET: &str = "org.gnome.SettingsDaemon.Datetime.target";
const DATETIME_COMPONENT: &str = "org.gnome.SettingsDaemon.Datetime";

/// Applications that can ask for a position, by package name on both
/// package systems.
const CLIENTS: [&str; 3] = ["gnome-weather", "gnome-maps", "gnome-clocks"];

/// A file and line that set a configuration value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Setter {
    pub path: String,
    pub line: u32,
}

impl Setter {
    fn evidence(&self, note: impl Into<String>) -> Evidence {
        at(&self.path, Some(self.line)).with_note(note)
    }
}

/// A configuration value and the line that set it last.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Assigned<T> {
    pub value: T,
    pub at: Setter,
}

/// GeoClue's effective configuration. `None` means no readable file sets
/// the key, so GeoClue's own default holds.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Config {
    /// `[agent] whitelist`, split into its items.
    pub whitelist: Option<Assigned<Vec<String>>>,
    /// `[wifi] url`, escapes resolved.
    pub url: Option<Assigned<String>>,
    /// The last valid `enable` of each source section.
    pub enables: BTreeMap<String, Assigned<bool>>,
}

impl Config {
    /// The configuration files in the order GeoClue reads them: the main
    /// file, then the drop-ins ending in `.conf` by byte order of name.
    fn files(fs: &RootFs) -> Result<Vec<String>, FsError> {
        let mut names: Vec<String> = fs
            .read_dir(CONF_D)?
            .into_iter()
            .filter(|name| name.ends_with(".conf"))
            .collect();
        names.sort_unstable();
        let mut files = vec![MAIN.to_owned()];
        files.extend(names.iter().map(|name| join(CONF_D, name)));
        Ok(files)
    }

    /// Reads the effective configuration of the tree.
    fn read(fs: &RootFs) -> Result<Config, FsError> {
        let mut read = Vec::new();
        for path in Config::files(fs)? {
            // A file the doctor cannot read is one GeoClue skips too.
            let bytes = match fs.kind(&path)? {
                FileKind::File => fs.read(&path).ok().flatten(),
                _ => None,
            };
            read.push((path, bytes));
        }
        Ok(Config::layer(&read))
    }

    /// Layers files given in reading order; `None` bytes stand for a file
    /// that is missing or unreadable.
    pub(crate) fn layer(files: &[(String, Option<Vec<u8>>)]) -> Config {
        let mut config = Config::default();
        for (path, bytes) in files {
            let Some(groups) = bytes
                .as_deref()
                .and_then(|b| std::str::from_utf8(b).ok())
                .and_then(keyfile::parse)
            else {
                continue;
            };
            let setter = |line: u32| Setter {
                path: path.clone(),
                line,
            };
            if let Some(entry) = groups.get("agent").and_then(|g| g.get("whitelist")) {
                config.whitelist = Some(Assigned {
                    value: whitelist_items(&entry.value),
                    at: setter(entry.line),
                });
            }
            if let Some(entry) = groups.get("wifi").and_then(|g| g.get("url")) {
                config.url = Some(Assigned {
                    value: unescape(&entry.value),
                    at: setter(entry.line),
                });
            }
            for section in SOURCES.iter().chain([&IP_SOURCE]) {
                let Some(entry) = groups.get(*section).and_then(|g| g.get("enable")) else {
                    continue;
                };
                // An invalid value is dropped: the earlier state holds.
                if let Some(value) = parse_enable(&entry.value) {
                    config.enables.insert(
                        (*section).to_owned(),
                        Assigned {
                            value,
                            at: setter(entry.line),
                        },
                    );
                }
            }
        }
        config
    }

    /// The whitelist's items; none when no file sets it.
    pub(crate) fn items(&self) -> &[String] {
        self.whitelist.as_ref().map_or(&[], |w| w.value.as_slice())
    }

    /// Whether the whitelist has no item, so GeoClue serves everyone.
    pub(crate) fn open(&self) -> bool {
        self.items().is_empty()
    }
}

/// The items of a whitelist value, split as GLib splits a string list:
/// at each `;` that is not escaped, keeping empty items except the one a
/// final `;` leaves, and keeping blanks.
pub(crate) fn whitelist_items(value: &str) -> Vec<String> {
    string_list(value)
}

/// GLib's reading of a boolean: `true` or `1`, `false` or `0`, exactly,
/// trailing blanks aside; `None` for anything else.
pub(crate) fn parse_enable(value: &str) -> Option<bool> {
    match value.trim_end_matches(|c: char| c.is_ascii_whitespace()) {
        "true" | "1" => Some(true),
        "false" | "0" => Some(false),
        _ => None,
    }
}

/// The host part of a URL, lower-cased: what follows `//` up to the path,
/// query or fragment, without user information or port. `None` when the
/// value has no authority or an empty host.
pub(crate) fn url_host(url: &str) -> Option<String> {
    let rest = match url.find("://") {
        Some(index) => {
            let scheme = &url[..index];
            let valid = scheme
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphabetic())
                && scheme
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
            if !valid {
                return None;
            }
            &url[index + 3..]
        }
        None => url.strip_prefix("//")?,
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host_port = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    let host = if let Some(bracketed) = host_port.strip_prefix('[') {
        bracketed.split_once(']').map(|(h, _)| h)?
    } else {
        host_port.split(':').next().unwrap_or_default()
    };
    (!host.is_empty()).then(|| host.to_ascii_lowercase())
}

/// Whether a URL's host is the retired Mozilla location service.
pub(crate) fn is_retired(url: &str) -> bool {
    url_host(url).is_some_and(|host| host == RETIRED_HOST)
}

/// Whether `bytes` holds `marker`.
pub(crate) fn has_marker(bytes: &[u8], marker: &[u8]) -> bool {
    !marker.is_empty() && bytes.windows(marker.len()).any(|w| w == marker)
}

/// Whether an agent with `id` may register: GeoClue installed and running,
/// and `id` one of the whitelist's items, which must not be empty.
pub(crate) fn may_register(present: bool, masked: bool, items: &[String], id: &str) -> bool {
    present && !masked && items.iter().any(|item| item == id)
}

/// One source section and whether it is effectively enabled.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Source {
    pub name: &'static str,
    pub enabled: bool,
    /// The lines that decided its state; none for the built-in default.
    pub decided_by: Vec<Setter>,
}

/// The known sources' effective states: every section GeoClue knows
/// (`[ip]` with the marker), enabled unless a valid `enable` turns it
/// off, and WiFi and 3G off when the WiFi URL is set empty while either
/// is on.
pub(crate) fn sources(config: &Config, ip_known: bool) -> Vec<Source> {
    let mut sources: Vec<Source> = SOURCES
        .iter()
        .chain(ip_known.then_some(&IP_SOURCE))
        .map(|name| {
            let set = config.enables.get(*name);
            Source {
                name,
                enabled: set.is_none_or(|a| a.value),
                decided_by: set.map(|a| a.at.clone()).into_iter().collect(),
            }
        })
        .collect();
    if let Some(url) = config.url.as_ref().filter(|u| u.value.is_empty()) {
        let radio = |s: &Source| matches!(s.name, "wifi" | "3g");
        if sources.iter().any(|s| radio(s) && s.enabled) {
            for source in sources.iter_mut().filter(|s| radio(s)) {
                if source.enabled {
                    source.enabled = false;
                    source.decided_by.push(url.at.clone());
                }
            }
        }
    }
    sources
}

/// A resolved GSettings value: `None` origin when the schema or key is
/// not installed, so the schema default the doctor knows applies.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Setting {
    pub value: Value,
    pub origin: Option<Origin>,
}

impl Setting {
    fn is_true(&self) -> bool {
        self.value == Value::Bool(true)
    }

    /// Whether the user's dconf database or a system one set the value.
    pub(crate) fn explicit(&self) -> bool {
        matches!(
            self.origin,
            Some(Origin::User { .. } | Origin::Database { .. })
        )
    }

    /// The layer that settled the value, for the finding's prose.
    fn layer(&self) -> &'static str {
        match self.origin {
            Some(Origin::User { .. }) => "the user's dconf database",
            Some(Origin::Database { .. }) => "a system dconf database",
            Some(Origin::Override { .. }) => "a vendor override",
            Some(Origin::Default { .. }) | None => "the schema default",
        }
    }

    /// The value's origin as evidence, with `what` in the note.
    fn evidence(&self, what: &str) -> Option<Evidence> {
        let origin = self.origin.as_ref()?;
        Some(at(origin.path(), origin.line()).with_note(format!(
            "{what} is {} from {}",
            show(&self.value),
            self.layer()
        )))
    }
}

/// A value as a finding quotes it.
fn show(value: &Value) -> String {
    match value {
        Value::Bool(b) => b.to_string(),
        Value::String(s) => s.clone(),
        other => format!("{other:?}"),
    }
}

/// An autostart entry that starts the demo agent in a session.
#[derive(Debug, Clone)]
pub(crate) struct DemoEntry {
    /// The autostart item, for the hiding fix.
    pub item: Item,
    /// The entry's file.
    pub path: String,
    /// Its `Exec=` line.
    pub exec_line: Option<u32>,
}

impl DemoEntry {
    fn evidence(&self) -> Evidence {
        at(&self.path, self.exec_line).with_note(format!(
            "{} starts {DEMO_PROGRAM}, which registers as {DEMO_ID}",
            self.item.id
        ))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct AgentMask {
    path: String,
    target: Option<PathBuf>,
}

/// The sway session agent's unit, as the user-unit search path has it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct SessionAgent {
    /// The first unit file of the name.
    pub unit: Option<String>,
    /// Every entry of the name that masks it.
    masks: Vec<AgentMask>,
    /// The first wants link of the session target.
    pub wants: Option<String>,
}

impl SessionAgent {
    fn read(fs: &RootFs, home: Option<&str>) -> Result<SessionAgent, FsError> {
        let mut agent = SessionAgent::default();
        let link = format!("{AGENT_TARGET}.wants/{AGENT_UNIT}");
        for dir in units::dirs(home) {
            let path = join(&dir, AGENT_UNIT);
            if units::links_to_null(fs, &path)? {
                let target = fs.link_target(&path)?;
                agent.masks.push(AgentMask { path, target });
            } else if fs.kind(&path)? == FileKind::File {
                if fs.read(&path)?.unwrap_or_default().is_empty() {
                    agent.masks.push(AgentMask { path, target: None });
                } else if agent.unit.is_none() {
                    agent.unit = Some(path);
                }
            }
            let wants = join(&dir, &link);
            if agent.wants.is_none()
                && fs.is_link(&wants)?
                && !units::links_to_null(fs, &wants)?
                && fs.kind(&wants)? == FileKind::File
            {
                agent.wants = Some(wants);
            }
        }
        Ok(agent)
    }

    /// Whether the agent starts with the sway session.
    pub(crate) fn starts(&self) -> bool {
        self.unit.is_some() && self.masks.is_empty() && self.wants.is_some()
    }

    fn evidence(&self) -> Vec<Evidence> {
        let mut evidence = Vec::new();
        if let Some(unit) = &self.unit {
            evidence.push(
                at(unit, None).with_note(format!("{AGENT_UNIT} registers as {SESSION_AGENT_ID}")),
            );
        }
        if let Some(wants) = &self.wants {
            evidence.push(at(wants, None).with_note(format!("{AGENT_TARGET} starts {AGENT_UNIT}")));
        }
        evidence
    }
}

/// A settings daemon plugin that asks for a position while the switch is
/// on, with the settings that turn it on.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Dependent {
    NightLight(Vec<Setting>),
    TimeZone(Setting),
}

/// One session's part of the model.
#[derive(Debug, Clone)]
pub(crate) struct SessionLocation {
    pub session: Session,
    pub enabled: Setting,
    pub accuracy: Setting,
    pub demo: Vec<DemoEntry>,
    /// Whether the session agent starts (sway only).
    pub session_agent: bool,
    pub dependents: Vec<Dependent>,
}

impl SessionLocation {
    /// Whether the switch is effectively on.
    fn switch_on(&self) -> bool {
        self.enabled.is_true()
    }

    /// Whether an agent starts.
    fn has_agent(&self) -> bool {
        !self.demo.is_empty() || self.session_agent
    }

    /// Whether location is in use: the switch on, or an agent starting.
    fn in_use(&self) -> bool {
        self.switch_on() || self.has_agent()
    }

    /// What puts location in use, as evidence.
    fn use_evidence(&self, agent: &SessionAgent) -> Vec<Evidence> {
        let mut evidence = Vec::new();
        if self.switch_on() {
            evidence.extend(self.enabled.evidence(&format!(
                "The Location switch of the {} session",
                self.session
            )));
        }
        evidence.extend(self.demo.iter().map(DemoEntry::evidence));
        if self.session_agent {
            evidence.extend(agent.evidence());
        }
        evidence
    }
}

/// The location model of a tree.
pub(crate) struct Model {
    pub present: bool,
    pub package: &'static str,
    /// The package database, for evidence.
    pub database: String,
    pub masked: bool,
    pub config: Config,
    pub ip_known: bool,
    pub retired_built_in: bool,
    pub agent: SessionAgent,
    pub sessions: Vec<SessionLocation>,
    pub clients: Vec<&'static str>,
    user_autostart: Option<String>,
}

impl Model {
    /// Reads the model for the sessions the world judges.
    pub(crate) fn read(world: &World) -> Result<Model, CheckError> {
        let inputs = &world.inputs;
        let fs = &inputs.fs;
        let home = inputs.home.as_deref();
        let (package, database) = match inputs.system {
            PackageSystem::Dpkg => ("geoclue-2.0", dpkg::STATUS.to_owned()),
            PackageSystem::Rpm => (
                "geoclue2",
                rpmdb::locate(fs)?
                    .unwrap_or("/usr/lib/sysimage/rpm/rpmdb.sqlite")
                    .to_owned(),
            ),
        };
        let binary = fs.read(BINARY).ok().flatten().unwrap_or_default();
        let agent = SessionAgent::read(fs, home)?;
        let settings = Settings::load(fs, home)?;
        let resolver = Resolver::new(fs, home);
        let autostart = world.autostart()?;
        let mut sessions = Vec::new();
        for model in &world.models {
            let session = model.spec.session;
            let resolve = |schema: &str, key: &str, default: Value| {
                let resolved = settings.key(schema, key).and_then(|(s, k)| {
                    let path = s.path.as_ref()?;
                    Some(settings.resolve(s, path, k, &model.desktops))
                });
                match resolved {
                    Some(r) => Setting {
                        value: r.value,
                        origin: Some(r.origin),
                    },
                    None => Setting {
                        value: default,
                        origin: None,
                    },
                }
            };
            let demo = autostart
                .iter()
                .filter(|(s, _)| *s == session)
                .flat_map(|(_, items)| items)
                .filter(|item| item.started())
                .filter_map(|item| {
                    let entry = item.winner.as_ref()?;
                    (entry.program().as_deref() == Some(DEMO_PROGRAM)).then(|| DemoEntry {
                        item: item.clone(),
                        path: entry.path.clone(),
                        exec_line: entry.keys.get("Exec").map(|e| e.line),
                    })
                })
                .collect();
            let mut dependents = Vec::new();
            let night = [
                resolve(COLOR, "night-light-enabled", Value::Bool(false)),
                resolve(COLOR, "night-light-schedule-automatic", Value::Bool(true)),
            ];
            if night.iter().all(Setting::is_true)
                && plugin_starts(fs, &resolver, model.spec, COLOR_TARGET, COLOR_COMPONENT)?
            {
                dependents.push(Dependent::NightLight(night.to_vec()));
            }
            let time = resolve(DATETIME, "automatic-timezone", Value::Bool(false));
            if time.is_true()
                && plugin_starts(
                    fs,
                    &resolver,
                    model.spec,
                    DATETIME_TARGET,
                    DATETIME_COMPONENT,
                )?
            {
                dependents.push(Dependent::TimeZone(time));
            }
            sessions.push(SessionLocation {
                session,
                enabled: resolve(LOCATION, "enabled", Value::Bool(false)),
                accuracy: resolve(
                    LOCATION,
                    "max-accuracy-level",
                    Value::String("exact".to_owned()),
                ),
                demo,
                session_agent: session == Session::Sway && agent.starts(),
                dependents,
            });
        }
        Ok(Model {
            present: inputs.is_installed(package),
            package,
            database,
            masked: units::links_to_null(fs, SYSTEM_MASK)?,
            config: Config::read(fs)?,
            ip_known: has_marker(&binary, IP_MARKER),
            retired_built_in: has_marker(&binary, RETIRED_HOST.as_bytes()),
            agent,
            sessions,
            clients: CLIENTS
                .into_iter()
                .filter(|c| inputs.is_installed(c))
                .collect(),
            user_autostart: inputs.in_home(".config/autostart"),
        })
    }

    /// Whether GeoClue runs: installed and not masked.
    fn runs(&self) -> bool {
        self.present && !self.masked
    }

    /// Whether the demo agent may register.
    fn demo_registers(&self) -> bool {
        may_register(self.present, self.masked, self.config.items(), DEMO_ID)
    }

    /// The sessions with location in use.
    fn in_use(&self) -> Vec<&SessionLocation> {
        self.sessions.iter().filter(|s| s.in_use()).collect()
    }

    /// The whitelist's last setter, as evidence; GeoClue's default when
    /// no readable file sets it.
    fn whitelist_evidence(&self) -> Evidence {
        match &self.config.whitelist {
            Some(set) if set.value.is_empty() => set.at.evidence(
                "the last file that sets the agent whitelist sets it empty, with no item",
            ),
            Some(set) => set.at.evidence(format!(
                "the agent whitelist holds {}",
                quoted_items(&set.value)
            )),
            None => at(BINARY, None).with_note(
                "the agent whitelist is unset: no readable file sets it, and GeoClue's own default has no whitelist",
            ),
        }
    }
}

/// Items as a finding quotes them.
fn quoted_items(items: &[String]) -> String {
    items
        .iter()
        .map(|item| format!("\"{item}\""))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Whether a settings daemon plugin starts in a session: the session
/// target starts its target, or the session's required components name
/// it.
fn plugin_starts(
    fs: &RootFs,
    resolver: &Resolver,
    spec: &Spec,
    target: &str,
    component: &str,
) -> Result<bool, FsError> {
    if resolver.starts(spec, target)? {
        return Ok(true);
    }
    let bytes = fs.read(spec.gnome_session_file)?.unwrap_or_default();
    Ok(KeyFile::parse_group(&bytes, "GNOME Session")
        .list("RequiredComponents")
        .is_some_and(|items| items.iter().any(|item| item.trim() == component)))
}

/// The four location checks. They share one [`Shared`] model per report
/// or fix plan through the run's [`CheckRun`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum LocationCheck {
    /// LOC-001: the switch is on but no agent answers.
    Switch = 1,
    /// LOC-002: GeoClue missing, masked, or refusing the agent.
    Service,
    /// LOC-003: the switch does not do what it says.
    Meaning,
    /// LOC-004: no usable position source.
    Sources,
}

/// Every location check, in id order.
pub(super) fn checks() -> Vec<Box<dyn Check>> {
    use LocationCheck::*;
    [Switch, Service, Meaning, Sources]
        .into_iter()
        .map(|check| Box::new(check) as Box<dyn Check>)
        .collect()
}

/// The sessions a check ran for but could not judge, with the reason.
type Unjudged = Vec<(Session, &'static str)>;

/// What the four checks read: the sessions they can judge (installed, on
/// the 3.2-or-newer startup layout), the builtin sessions they skip, and
/// the location model of the judged sessions.
struct Shared {
    world: World,
    unjudged: Unjudged,
    model: Option<Model>,
}

impl Shared {
    fn read(cx: &Context) -> Result<Shared, CheckError> {
        let mut world = World::read(cx)?;
        let unjudged = world.require_modern(true, BOTH);
        let model = if world.models.is_empty() {
            None
        } else {
            Some(Model::read(&world)?)
        };
        Ok(Shared {
            world,
            unjudged,
            model,
        })
    }
}

impl LocationCheck {
    fn id(self) -> CheckId {
        CheckId::new(Area::Loc, self as u16)
    }

    fn evaluate(
        self,
        cx: &Context,
        run: &mut CheckRun,
    ) -> Result<(Vec<Proposal>, Unjudged), CheckError> {
        let shared = run.model(|| Shared::read(cx))?;
        let Some(model) = &shared.model else {
            return Ok((Vec::new(), shared.unjudged.clone()));
        };
        let manual = |findings: Vec<Finding>| findings.into_iter().map(Proposal::manual).collect();
        let proposals = match self {
            Self::Switch => switch_fixes(&shared.world, model)?,
            Self::Service => manual(service(model)?),
            Self::Meaning => meaning_fixes(&shared.world, model)?,
            Self::Sources => manual(position_sources(model)?),
        };
        Ok((proposals, shared.unjudged.clone()))
    }
}

impl Check for LocationCheck {
    fn info(&self) -> CheckInfo {
        let (title, fix_class) = match self {
            Self::Switch => (
                "The Location switch is on but nothing answers location requests",
                FixClass::Guided,
            ),
            Self::Service => (
                "GeoClue is missing, masked, or refuses the session's location agent",
                FixClass::ReportOnly,
            ),
            Self::Meaning => (
                "The Location switch does not do what it says",
                FixClass::Auto,
            ),
            Self::Sources => (
                "GeoClue has no usable position source",
                FixClass::ReportOnly,
            ),
        };
        CheckInfo {
            id: self.id(),
            title,
            sessions: BOTH,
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
        let (proposals, unjudged) = self.evaluate(cx, run)?;
        Ok(Judged {
            findings: proposals.into_iter().map(|p| p.finding).collect(),
            unjudged,
        })
    }

    fn fixes(&self, cx: &Context) -> Result<Vec<Proposal>, CheckError> {
        self.fixes_in(cx, &mut CheckRun::default())
    }

    fn fixes_in(&self, cx: &Context, run: &mut CheckRun) -> Result<Vec<Proposal>, CheckError> {
        Ok(self.evaluate(cx, run)?.0)
    }

    fn has_file_fixes(&self) -> bool {
        matches!(self, Self::Switch | Self::Meaning)
    }
}

/// A finding of one session, or of the whole system (`None`).
fn located(
    id: CheckId,
    severity: Severity,
    session: Option<Session>,
    message: String,
    evidence: Vec<Evidence>,
    class: FixClass,
    fix: impl Into<String>,
) -> Finding {
    let sessions: Vec<Session> = session.into_iter().collect();
    finding(id, severity, &sessions, message, evidence, class, fix)
}

/// LOC-001 with its fixes: the switch is on, GeoClue runs and wants an
/// agent, and none starts.
fn switch_fixes(world: &World, model: &Model) -> Result<Vec<Proposal>, CheckError> {
    if !model.runs() || model.config.open() {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for s in &model.sessions {
        if !s.switch_on() || s.has_agent() {
            continue;
        }
        let mut evidence: Vec<Evidence> = s
            .enabled
            .evidence(&format!("The Location switch of the {} session", s.session))
            .into_iter()
            .collect();
        let mut named = Vec::new();
        for dependent in &s.dependents {
            match dependent {
                Dependent::NightLight(settings) => {
                    named.push(
                        "Night Light gets no position: it reuses its last stored coordinates while they are still valid, else it keeps a fixed 20:00–06:00 schedule"
                            .to_owned(),
                    );
                    for (setting, key) in settings
                        .iter()
                        .zip(["night-light-enabled", "night-light-schedule-automatic"])
                    {
                        evidence.extend(setting.evidence(key));
                    }
                }
                Dependent::TimeZone(setting) => {
                    named.push(
                        "the automatic time zone (automatic-timezone) cannot follow the machine's position"
                            .to_owned(),
                    );
                    evidence.extend(setting.evidence("automatic-timezone"));
                }
            }
        }
        let severity = if named.is_empty() {
            Severity::Info
        } else {
            Severity::Warning
        };
        let consequence = if named.is_empty() {
            if model.clients.is_empty() {
                "No application known to ask for a position is installed.".to_owned()
            } else {
                format!(
                    "Installed applications that ask for a position get none: {}.",
                    model.clients.join(", ")
                )
            }
        } else {
            format!("{}.", capitalize(&named.join("; ")))
        };
        let message = format!(
            "The Location switch is on in the {} session, from {}, but no location agent starts there; GeoClue's agent whitelist is not empty, so it waits for an agent and then fails every location request. {consequence}",
            s.session,
            s.enabled.layer(),
        );
        let (class, summary, repair, more) = if s.session == Session::Sway {
            agent_fix(world, &model.agent)
        } else {
            (
                FixClass::ReportOnly,
                format!(
                    "Start a location agent in the i3 session (an autostart entry running {DEMO_PROGRAM}), or turn the Location switch off."
                ),
                Repair::None,
                Vec::new(),
            )
        };
        evidence.extend(more);
        out.push(Proposal {
            finding: located(
                LocationCheck::Switch.id(),
                severity,
                Some(s.session),
                message,
                evidence,
                class,
                summary,
            ),
            repair,
        });
    }
    Ok(out)
}

/// The fix for the sway session agent: remove the user's own masks, and
/// add the user's wants link when nothing wants the unit. Anything else
/// is advice.
fn agent_fix(world: &World, agent: &SessionAgent) -> (FixClass, String, Repair, Vec<Evidence>) {
    let user_dir = world.inputs.in_home(".config/systemd/user");
    let advice = |text: String, evidence: Vec<Evidence>| {
        (FixClass::ReportOnly, text, Repair::None, evidence)
    };
    let Some(unit) = &agent.unit else {
        return advice(
            format!(
                "Install the package that ships {AGENT_UNIT}, or turn the Location switch off."
            ),
            Vec::new(),
        );
    };
    let in_user_dir = |path: &str| {
        user_dir
            .as_deref()
            .is_some_and(|dir| path.starts_with(&format!("{dir}/")))
    };
    let user_wants = user_dir
        .as_deref()
        .map(|dir| join(dir, &format!("{AGENT_TARGET}.wants/{AGENT_UNIT}")));
    let enable = || {
        user_wants.clone().map(|path| FileEdit {
            path,
            edit: Edit::CreateLink {
                target: unit.clone(),
            },
        })
    };
    if !agent.masks.is_empty() {
        let mask_evidence = agent
            .masks
            .iter()
            .map(|mask| {
                let owner = if in_user_dir(&mask.path) {
                    "the user"
                } else {
                    "the administrator"
                };
                at(&mask.path, None).with_note(format!("{AGENT_UNIT} is masked by {owner}"))
            })
            .collect();
        if !agent.masks.iter().all(|mask| in_user_dir(&mask.path)) {
            return advice(
                format!(
                    "An administrator masked {AGENT_UNIT}; ask them to unmask it, or turn the Location switch off."
                ),
                mask_evidence,
            );
        }
        let edits: Option<Vec<FileEdit>> = agent
            .masks
            .iter()
            .map(|mask| {
                mask.target.clone().map(|target| FileEdit {
                    path: mask.path.clone(),
                    edit: Edit::RemoveLink { target },
                })
            })
            .collect();
        let Some(mut edits) = edits else {
            return advice(
                format!("Unmask {AGENT_UNIT} manually, or turn the Location switch off."),
                mask_evidence,
            );
        };
        let mut summary = format!("Remove your mask of {AGENT_UNIT}");
        if agent.wants.is_none() {
            let Some(edit) = enable() else {
                return advice(format!("Unmask and enable {AGENT_UNIT}."), mask_evidence);
            };
            summary.push_str(&format!(" and link it into {}", edit.path));
            edits.push(edit);
        }
        summary.push_str(", so the session agent starts with sway.");
        return (
            FixClass::Guided,
            summary,
            Repair::Edits(edits),
            mask_evidence,
        );
    }
    let unit_evidence = vec![at(unit, None).with_note(format!(
        "{AGENT_UNIT} is installed, but {AGENT_TARGET} does not want it"
    ))];
    match enable() {
        Some(edit) if agent.wants.is_none() => (
            FixClass::Guided,
            format!(
                "Link {unit} into {}, so the session agent starts with sway.",
                edit.path
            ),
            Repair::Edits(vec![edit]),
            unit_evidence,
        ),
        _ => advice(
            format!("Enable {AGENT_UNIT} for {AGENT_TARGET}, or turn the Location switch off."),
            unit_evidence,
        ),
    }
}

fn capitalize(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// LOC-002: GeoClue missing or masked while location is in use, or an
/// agent it refuses.
fn service(model: &Model) -> Result<Vec<Finding>, CheckError> {
    let in_use = model.in_use();
    let mut out = Vec::new();
    let used = |s: &[&SessionLocation]| {
        let sessions: Vec<Session> = s.iter().map(|s| s.session).collect();
        the_sessions(&sessions)
    };
    let use_evidence = |s: &[&SessionLocation]| -> Vec<Evidence> {
        s.iter()
            .flat_map(|s| s.use_evidence(&model.agent))
            .collect()
    };
    if !model.present {
        if !in_use.is_empty() {
            let mut evidence = vec![at(&model.database, None).with_note(format!(
                "the package database does not list {} as installed",
                model.package
            ))];
            evidence.extend(use_evidence(&in_use));
            out.push(located(
                LocationCheck::Service.id(),
                Severity::Error,
                None,
                format!(
                    "Location is in use in {}, but GeoClue ({}) is not installed, so no location request can be answered.",
                    used(&in_use),
                    model.package
                ),
                evidence,
                FixClass::ReportOnly,
                format!("Install {}.", model.package),
            ));
        }
        return Ok(out);
    }
    if model.masked {
        if !in_use.is_empty() {
            let mut evidence = vec![
                at(SYSTEM_MASK, None).with_note("geoclue.service is masked: it links to /dev/null"),
            ];
            evidence.extend(use_evidence(&in_use));
            out.push(located(
                LocationCheck::Service.id(),
                Severity::Error,
                None,
                format!(
                    "Location is in use in {}, but the GeoClue service is masked, so it never starts and no location request can be answered.",
                    used(&in_use)
                ),
                evidence,
                FixClass::ReportOnly,
                "Unmask it with `sudo systemctl unmask geoclue.service`.",
            ));
        }
        return Ok(out);
    }
    if model.config.open() {
        return Ok(out);
    }
    let items = model.config.items();
    for s in &model.sessions {
        let mut refused: Vec<(&str, Vec<Evidence>)> = Vec::new();
        if !s.demo.is_empty() && !items.iter().any(|item| item == DEMO_ID) {
            refused.push((DEMO_ID, s.demo.iter().map(DemoEntry::evidence).collect()));
        }
        if s.session_agent && !items.iter().any(|item| item == SESSION_AGENT_ID) {
            refused.push((SESSION_AGENT_ID, model.agent.evidence()));
        }
        for (id, agent_evidence) in refused {
            let mut evidence = vec![model.whitelist_evidence()];
            evidence.extend(agent_evidence);
            out.push(located(
                LocationCheck::Service.id(),
                Severity::Error,
                Some(s.session),
                format!(
                    "The location agent {id} starts in the {} session, but GeoClue's agent whitelist ({}) does not list it, so GeoClue refuses it and fails every location request there.",
                    s.session,
                    quoted_items(items)
                ),
                evidence,
                FixClass::ReportOnly,
                format!(
                    "Add {id} to the whitelist in a file under {CONF_D}, or stop the agent."
                ),
            ));
        }
    }
    Ok(out)
}

/// LOC-003 with its fixes: an empty whitelist, or the demo agent
/// overriding an explicitly off switch or an accuracy cap.
fn meaning_fixes(world: &World, model: &Model) -> Result<Vec<Proposal>, CheckError> {
    let mut out = Vec::new();
    if model.present && model.config.open() {
        out.push(Proposal::manual(located(
            LocationCheck::Meaning.id(),
            Severity::Warning,
            None,
            "GeoClue's agent whitelist has no item, so GeoClue gives every program a position in every session, without an agent and without asking, whatever the Location switch says.".to_owned(),
            vec![model.whitelist_evidence()],
            FixClass::ReportOnly,
            format!(
                "Set [agent] whitelist to the agents you use (geoclue-demo-agent;gnome-shell;) in a file under {CONF_D}."
            ),
        )));
    }
    if !model.demo_registers() {
        return Ok(out);
    }
    for s in &model.sessions {
        for entry in &s.demo {
            if s.enabled.value == Value::Bool(false) && s.enabled.explicit() {
                let mut evidence: Vec<Evidence> = s
                    .enabled
                    .evidence(&format!("The Location switch of the {} session", s.session))
                    .into_iter()
                    .collect();
                evidence.push(entry.evidence());
                let message = format!(
                    "The Location switch is off in the {} session, set in {}, but {} starts the demo agent ({DEMO_ID}) there, which never reads the switch: programs that do not consult it, such as a browser, Maps or Weather, still get the exact position.",
                    s.session,
                    s.enabled.layer(),
                    entry.path
                );
                let user_own = model
                    .user_autostart
                    .as_deref()
                    .is_some_and(|dir| entry.path.starts_with(&format!("{dir}/")));
                let shadow = if user_own {
                    None
                } else {
                    hide(world, &entry.item)?
                };
                let proposal = match shadow {
                    Some((edit, target)) => Proposal {
                        finding: located(
                            LocationCheck::Meaning.id(),
                            Severity::Warning,
                            Some(s.session),
                            message,
                            evidence,
                            FixClass::Auto,
                            format!(
                                "Create {target} with Hidden=true, which keeps the demo agent from starting for you."
                            ),
                        ),
                        repair: Repair::Edits(vec![edit]),
                    },
                    None => Proposal::manual(located(
                        LocationCheck::Meaning.id(),
                        Severity::Warning,
                        Some(s.session),
                        message,
                        evidence,
                        FixClass::ReportOnly,
                        format!(
                            "Add Hidden=true to {}, or turn the Location switch on if programs may have your position.",
                            entry.path
                        ),
                    )),
                };
                out.push(proposal);
            }
            if s.accuracy.value != Value::String("exact".to_owned()) {
                let mut evidence: Vec<Evidence> = s
                    .accuracy
                    .evidence(&format!(
                        "The accuracy cap (max-accuracy-level) of the {} session",
                        s.session
                    ))
                    .into_iter()
                    .collect();
                evidence.push(entry.evidence());
                out.push(Proposal::manual(located(
                    LocationCheck::Meaning.id(),
                    Severity::Info,
                    Some(s.session),
                    format!(
                        "The accuracy cap is {} in the {} session, from {}, but {} starts the demo agent ({DEMO_ID}) there, which ignores it and offers every program the exact position, the highest accuracy.",
                        show(&s.accuracy.value),
                        s.session,
                        s.accuracy.layer(),
                        entry.path
                    ),
                    evidence,
                    FixClass::ReportOnly,
                    "Stop the demo agent if the cap matters; it cannot apply one.",
                )));
            }
        }
    }
    Ok(out)
}

/// LOC-004: no position source GeoClue could use, or the retired WiFi
/// service.
fn position_sources(model: &Model) -> Result<Vec<Finding>, CheckError> {
    if !model.present || (model.in_use().is_empty() && !model.config.open()) {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    let states = sources(&model.config, model.ip_known);
    if states.iter().all(|s| !s.enabled) {
        let mut evidence: Vec<Evidence> = Vec::new();
        let mut seen: Vec<&Setter> = Vec::new();
        for source in &states {
            for setter in &source.decided_by {
                if !seen.contains(&setter) {
                    seen.push(setter);
                    evidence
                        .push(setter.evidence(format!("decides that [{}] is off", source.name)));
                }
            }
        }
        if model.ip_known {
            evidence.push(at(BINARY, None).with_note(
                "the binary carries the reallyfreegeoip marker, so it has the [ip] source",
            ));
        }
        let names: Vec<String> = states.iter().map(|s| format!("[{}]", s.name)).collect();
        out.push(located(
            LocationCheck::Sources.id(),
            Severity::Warning,
            None,
            format!(
                "Every position source GeoClue knows is disabled ({}), so it cannot find a position for anyone.",
                names.join(", ")
            ),
            evidence,
            FixClass::ReportOnly,
            format!("Enable a source (enable=true) in a file under {CONF_D}."),
        ));
    }
    let wifi = states.iter().any(|s| s.name == "wifi" && s.enabled);
    let retired = match &model.config.url {
        Some(url) if is_retired(&url.value) => Some(url.at.evidence(format!(
            "the WiFi URL points at {RETIRED_HOST}, a service that was shut down"
        ))),
        None if model.retired_built_in => Some(at(BINARY, None).with_note(format!(
            "no file sets [wifi] url, and GeoClue's built-in WiFi URL points at {RETIRED_HOST}, a service that was shut down"
        ))),
        _ => None,
    };
    if let Some(evidence) = retired.filter(|_| wifi) {
        out.push(located(
            LocationCheck::Sources.id(),
            Severity::Warning,
            None,
            format!(
                "GeoClue's WiFi source asks {RETIRED_HOST}, the retired Mozilla location service, so WiFi positioning gets no answer."
            ),
            vec![evidence],
            FixClass::ReportOnly,
            format!("Set [wifi] url to a working service in a file under {CONF_D}."),
        ));
    }
    Ok(out)
}

#[cfg(test)]
mod tests;
