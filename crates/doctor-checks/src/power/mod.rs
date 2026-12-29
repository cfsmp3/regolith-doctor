//! The power checks for idle, sleep, the lid, keys, battery policy and
//! keep-awake requests in each Regolith session.
//!
//! In the i3 session GNOME Settings Daemon's power plugin suspends on idle
//! (with gnome-flashback's idle monitor), gnome-flashback's screensaver
//! locks before sleep, and logind handles the lid. In the sway session
//! regolith-powerd runs swayidle, which does both, and holds logind's lid
//! inhibitor; without it logind handles the lid there too.
//!
//! Every check reads files only: unit files, the swayidle configuration
//! file, the settings model, the session model and the window manager
//! configuration model. Nothing is started, queried or written. A session
//! is judged when its session file exists; every finding names one
//! session, and its first evidence item's note is the finding's kind. A
//! builtin session of Regolith 3.0 or 3.1 has none of the user units and
//! drop-ins these checks read, so it is left unjudged with
//! `needs-3.2-session`.

mod battery;
mod brightness;
mod idle;
mod keep_awake;
mod keyboard;
mod keys;
mod lid;
mod logind;
pub(crate) mod swayidle;
pub(crate) mod units;

use doctor_core::fix::Proposal;
use doctor_core::gsettings::{Resolved, SessionInfo, Settings, sessions};
use doctor_core::gvariant::Value;
use doctor_core::registry::CheckRun;
use doctor_core::report::Skipped;
use doctor_core::session::{Inputs, SessionModel, Spec, join};
use doctor_core::version::Version;
use doctor_core::{
    Area, Check, CheckError, CheckId, CheckInfo, Context, Evidence, FileKind, Finding, FixClass,
    FsError, RootFs, Session, Severity,
};

use swayidle::Account;
use units::{Unit, Unusable};

const SESSIONS: &[Session] = &[Session::I3, Session::Sway];
const SWAY_ONLY: &[Session] = &[Session::Sway];

const POWER: &str = "org.gnome.settings-daemon.plugins.power";
const SCREENSAVER: &str = "org.gnome.desktop.screensaver";
const LOCKDOWN: &str = "org.gnome.desktop.lockdown";
pub(crate) const FLASHBACK: &str = "org.gnome.gnome-flashback";
pub(crate) const FLASHBACK_SCHEMA: &str =
    "/usr/share/glib-2.0/schemas/org.gnome.gnome-flashback.gschema.xml";

/// Regolith's power daemon.
const POWERD: &str = "regolith-powerd";
/// Its user unit.
const POWERD_UNIT: &str = "regolith-init-powerd.service";
/// The unit a newer powerd build runs swayidle in.
const SWAYIDLE_UNIT: &str = "regolith-swayidle.service";
/// The target that starts the sway session's user units.
const WAYLAND_TARGET: &str = "regolith-wayland.target";
/// The power plugin's component name and unit.
const GSD_POWER: &str = "org.gnome.SettingsDaemon.Power";
const GSD_POWER_UNIT: &str = "org.gnome.SettingsDaemon.Power.service";
/// gnome-flashback's component name and units.
const FLASHBACK_COMPONENT: &str = "gnome-flashback";
const FLASHBACK_UNIT: &str = "gnome-flashback.service";
const IDLE_MONITOR_UNIT: &str = "gnome-flashback-idle-monitor.service";
/// The drop-in folder of the X11 session's gnome-session target.
const X11_DROPINS: &str = "gnome-session@regolith-x11.target.d";
/// gnome-flashback's PAM file, which its screensaver needs to lock.
const FLASHBACK_PAM: &str = "/etc/pam.d/gnome-flashback";
/// The package database.
const DPKG_STATUS: &str = "/var/lib/dpkg/status";

/// The first powerd release whose lock before sleep follows the setting.
const LOCK_SETTING_VERSION: &str = "0.8.0";

macro_rules! power_checks {
    ($($(#[$doc:meta])* $name:ident = $number:literal, $class:ident, $files:literal, $skip_builtin:literal, $sessions:ident, $title:literal, $eval:path;)*) => {
        $(
            $(#[$doc])*
            #[derive(Debug, Clone, Copy, Default)]
            pub struct $name;

            impl $name {
                /// The check's id.
                pub const ID: CheckId = CheckId::new(Area::Pwr, $number);
                /// The fix class of the check.
                pub const FIX_CLASS: FixClass = FixClass::$class;
            }

            impl Check for $name {
                fn info(&self) -> CheckInfo {
                    CheckInfo {
                        id: Self::ID,
                        title: $title,
                        sessions: $sessions,
                        fix_class: Self::FIX_CLASS,
                    }
                }

                fn run(&self, cx: &Context) -> Result<Vec<Finding>, CheckError> {
                    Ok(self.judge(cx)?.findings)
                }

                fn judge(&self, cx: &Context) -> Result<doctor_core::Judged, CheckError> {
                    self.judge_in(cx, &mut CheckRun::default())
                }

                fn judge_in(&self, cx: &Context, run: &mut CheckRun) -> Result<doctor_core::Judged, CheckError> {
                    Ok(match run.model(|| Facts::gather(cx))? {
                        Some(facts) => doctor_core::Judged {
                            findings: $eval(facts)?.into_iter().map(|p| p.finding).collect(),
                            unjudged: facts.unjudged.iter().copied()
                                .filter(|(session, _)| $skip_builtin && $sessions.contains(session)).collect(),
                        },
                        None => doctor_core::Judged {
                            findings: Vec::new(),
                            unjudged: Vec::new(),
                        },
                    })
                }

                fn has_file_fixes(&self) -> bool {
                    $files
                }

                fn fixes(&self, cx: &Context) -> Result<Vec<Proposal>, CheckError> {
                    self.fixes_in(cx, &mut CheckRun::default())
                }

                fn fixes_in(&self, cx: &Context, run: &mut CheckRun) -> Result<Vec<Proposal>, CheckError> {
                    match run.model(|| Facts::gather(cx))? {
                        Some(facts) => $eval(facts),
                        None => Ok(Vec::new()),
                    }
                }
            }
        )*

        /// Every power check of this module, boxed for the registry.
        pub fn checks() -> Vec<Box<dyn Check>> {
            vec![$(Box::new($name)),*]
        }
    };
}

power_checks! {
    /// PWR-004: idle or sleep handled twice. See `docs/checks/PWR-004.md`.
    IdleTwice = 4, Guided, true, true, SESSIONS, "Idle or sleep handled twice, or by a swayidle file that stops or changes Regolith's", idle::pwr004;
    /// PWR-005: idle suspend and the lock before sleep the settings ask
    /// for but nothing does. See `docs/checks/PWR-005.md`.
    SleepNotDone = 5, ReportOnly, false, true, SESSIONS, "Idle suspend or the lock before sleep asked for but not done", idle::pwr005;
    /// PWR-006: the lid where logind decides. See `docs/checks/PWR-006.md`.
    LogindLid = 6, ReportOnly, false, true, SESSIONS, "The lid where logind decides does not sleep, or sleeps while docked", lid::pwr006;
    /// PWR-007: a power-key binding that powerd changes.
    PowerBinding = 7, Guided, true, true, SWAY_ONLY, "A power-key binding Regolith powerd changes", keys::pwr007;
    /// PWR-008: a configured power-button action blocked by system settings.
    BlockedPowerAction = 8, ReportOnly, false, true, SESSIONS, "The configured power-button action is blocked", keys::pwr008;
    /// PWR-009: logind's power and sleep key handling.
    LogindKeys = 9, ReportOnly, false, true, SESSIONS, "Logind key settings ignored or a key handled twice", keys::pwr009;
    /// PWR-010: the classic powerd build on a virtual machine.
    VmShutdown = 10, ReportOnly, false, true, SWAY_ONLY, "A virtual machine shutdown request runs the power-key action", keys::pwr010;
    /// PWR-011: invalid or unavailable UPower policy.
    BatteryPolicy = 11, ReportOnly, false, true, SESSIONS, "UPower overrides the configured battery policy", battery::pwr011;
    /// PWR-012: a second battery notifier.
    BatteryWarningsTwice = 12, ReportOnly, false, true, SESSIONS, "Battery warnings arrive twice", battery::pwr012;
    /// PWR-013: missing battery warnings.
    BatteryWarningsMissing = 13, ReportOnly, false, true, SESSIONS, "Battery warnings are missing in a session", battery::pwr013;
    /// PWR-014: screen-saver or DPMS settings overridden or ineffective.
    XsetIdle = 14, ReportOnly, false, false, SESSIONS, "xset screen-saver or DPMS settings the session overrides or cannot hear", keep_awake::pwr014;
    /// PWR-015: the screensaver proxy cannot receive keep-awake requests.
    ScreensaverProxy = 15, ReportOnly, false, false, SESSIONS, "Keep-awake requests reach nothing", keep_awake::pwr015;
    /// PWR-016: a user-started audio inhibitor beside the packaged copy.
    AudioInhibitorCopy = 16, ReportOnly, false, false, SESSIONS, "A user's own audio idle inhibitor beside the packaged one", keep_awake::pwr016;
    /// PWR-017: keep-awake rules and tools only one session honours.
    KeepAwakeParity = 17, ReportOnly, false, false, SESSIONS, "Keep-awake rules and tools that only one session honours", keep_awake::pwr017;
    /// PWR-018: no writer for the session's brightness settings.
    BrightnessSettings = 18, ReportOnly, false, false, SESSIONS, "No component acts on the screen brightness settings", brightness::pwr018;
    /// PWR-019: the sessions choose different backlights.
    BrightnessChooser = 19, ReportOnly, false, false, SESSIONS, "The two sessions drive different backlights", brightness::pwr019;
    /// PWR-020: ineffective brightness keys or controls.
    BrightnessControls = 20, ReportOnly, false, false, SESSIONS, "Brightness keys and controls with no effect", brightness::pwr020;
    /// PWR-021: a step that can take a raw panel to zero.
    BrightnessBlanking = 21, ReportOnly, false, false, SESSIONS, "A brightness step that can blank the panel", brightness::pwr021;
    /// PWR-022: a keyboard-light key cannot control the LED.
    KeyboardLightKeys = 22, Guided, false, false, SESSIONS, "Keyboard backlight keys that cannot control the light", keyboard::pwr022;
    /// PWR-023: UPower cannot offer all keyboard LEDs independently.
    KeyboardLightDevices = 23, ReportOnly, false, false, SESSIONS, "Keyboard backlights that UPower omits or combines", keyboard::pwr023;
    /// PWR-024: keyboard-light services that differ between sessions.
    KeyboardLightService = 24, ReportOnly, false, false, SESSIONS, "Keyboard backlight behavior that differs between sessions", keyboard::pwr024;
    /// PWR-025: another writer alongside the session daemon.
    KeyboardLightWriters = 25, ReportOnly, false, false, SESSIONS, "A configured writer competes with the keyboard backlight daemon", keyboard::pwr025;
}

/// One judged session.
struct Judged {
    /// The settings model's view: desktops and required components.
    pub info: SessionInfo,
    /// The session model.
    pub model: SessionModel,
}

/// Everything one run of a check reads.
struct Facts {
    context: Context,
    pub fs: RootFs,
    /// The home directory inside the root, if there is one.
    pub home: Option<String>,
    pub inputs: Inputs,
    pub settings: Settings,
    /// The judged sessions, i3 first.
    pub judged: Vec<Judged>,
    /// Whether the installed i3 session requires its power plugin.
    x11_requires_power: bool,
    /// The installed sessions left unjudged, with the reason.
    pub unjudged: Vec<(Session, &'static str)>,
    /// The session user, when the passwd database names it.
    pub account: Option<Account>,
    keys: keys::Inputs,
    battery: battery::Cache,
}

impl Facts {
    /// Reads what the checks judge; `None` when no Regolith session is
    /// installed, before anything else is read.
    fn gather(cx: &Context) -> Result<Option<Facts>, CheckError> {
        let installed: Vec<SessionInfo> = sessions(&cx.fs)?
            .into_iter()
            .filter(|info| info.installed)
            .collect();
        if installed.is_empty() {
            return Ok(None);
        }
        let inputs = Inputs::read(cx)?;
        let home = inputs.home.clone();
        let settings = Settings::load(&cx.fs, home.as_deref())?;
        let mut judged = Vec::new();
        let mut unjudged = Vec::new();
        let x11_requires_power = installed
            .iter()
            .any(|info| info.session == Session::I3 && info.requires(GSD_POWER));
        for info in installed {
            let Some(spec) = Spec::of(info.session) else {
                continue;
            };
            let model = SessionModel::build(&inputs, spec)?;
            if model.builtin.is_some() {
                unjudged.push((info.session, Skipped::NEEDS_32_SESSION));
                continue;
            }
            judged.push(Judged { info, model });
        }
        let account = match &inputs.user {
            Some(user) => swayidle::account(&cx.fs, &user.name)?,
            None => None,
        };
        Ok(Some(Facts {
            context: cx.clone(),
            fs: cx.fs.clone(),
            home,
            inputs,
            settings,
            judged,
            x11_requires_power,
            unjudged,
            account,
            keys: keys::Inputs::default(),
            battery: battery::Cache::default(),
        }))
    }

    /// A judged session.
    pub fn session(&self, session: Session) -> Option<&Judged> {
        self.judged.iter().find(|j| j.info.session == session)
    }

    /// The effective value of a non-relocatable key in a session.
    pub fn setting(&self, info: &SessionInfo, schema: &str, key: &str) -> Option<Resolved> {
        let (schema, key) = self
            .settings
            .key(schema, key)
            .filter(|(schema, _)| schema.path.is_some())?;
        let path = schema.path.as_deref().unwrap_or("/");
        Some(self.settings.resolve(schema, path, key, &info.desktops))
    }

    /// Whether a boolean key is true in a session; `None` when the
    /// installed schemas lack the key.
    pub fn flag(&self, info: &SessionInfo, schema: &str, key: &str) -> Option<(bool, Resolved)> {
        let resolved = self.setting(info, schema, key)?;
        Some((resolved.value == Value::Bool(true), resolved))
    }

    /// A unit's state.
    pub fn usable(&self, name: &str) -> Result<Result<units::Usable, Unusable>, FsError> {
        units::usable(&self.fs, self.home.as_deref(), name)
    }

    /// The version of an installed package.
    pub fn version(&self, package: &str) -> Option<&str> {
        self.inputs.installed.get(package).map(String::as_str)
    }
}

/// How Regolith's swayidle is run, from the unit files of the newer powerd
/// build.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Regime {
    /// No real `regolith-swayidle.service`: powerd starts swayidle itself,
    /// without `-C`.
    Direct,
    /// The first `regolith-swayidle.service` masks the unit: Regolith's
    /// swayidle does not run.
    Masked(String),
    /// The first one passes `-C`: swayidle reads only its own file.
    OwnFile(String),
    /// The first one passes no `-C`: swayidle reads the default file.
    DefaultFile(String),
}

/// Regolith's sway daemon and its swayidle.
#[derive(Debug, Clone)]
struct Sway {
    /// Why the daemon does not run by configuration; `None` when it runs.
    pub broken: Option<Evidence>,
    pub regime: Regime,
}

impl Sway {
    /// Works out whether regolith-powerd runs by configuration, and how it
    /// runs swayidle.
    pub fn read(facts: &Facts) -> Result<Sway, FsError> {
        let fs = &facts.fs;
        let home = facts.home.as_deref();
        let broken = facts.powerd_problem()?;
        // With no real entry anywhere (none, or masks only) powerd starts
        // swayidle itself; otherwise the first entry decides.
        let regime = match units::find_with_real(fs, home, SWAYIDLE_UNIT)? {
            (Unit::Absent, _) | (_, false) => Regime::Direct,
            (Unit::Masked(path), true) => Regime::Masked(path),
            (Unit::Real { path, text }, true) => {
                let words = units::exec_start(&text)
                    .map(|e| e.words)
                    .unwrap_or_default();
                if units::passes_config(&words) {
                    Regime::OwnFile(path)
                } else {
                    Regime::DefaultFile(path)
                }
            }
        };
        Ok(Sway { broken, regime })
    }

    /// Whether the daemon runs by configuration.
    pub fn daemon(&self) -> bool {
        self.broken.is_none()
    }

    /// Whether Regolith's swayidle runs.
    pub fn swayidle(&self) -> bool {
        self.daemon() && !matches!(self.regime, Regime::Masked(_))
    }

    /// Whether Regolith's swayidle reads the default configuration file.
    pub fn reads_default_file(&self) -> bool {
        self.swayidle() && !matches!(self.regime, Regime::OwnFile(_))
    }

    /// Why Regolith's swayidle does not run, as evidence.
    pub fn why_not(&self) -> Option<Evidence> {
        if let Some(broken) = &self.broken {
            return Some(broken.clone());
        }
        match &self.regime {
            Regime::Masked(path) => {
                Some(Evidence::file(path).with_note(format!("{SWAYIDLE_UNIT} is masked")))
            }
            _ => None,
        }
    }
}

impl Facts {
    /// The first reason powerd does not start in sway, if any.
    pub(super) fn powerd_problem(&self) -> Result<Option<Evidence>, FsError> {
        powerd_problem(&self.inputs)
    }
}

/// The first reason the sway power daemon cannot start.
pub(crate) fn powerd_problem(inputs: &Inputs) -> Result<Option<Evidence>, FsError> {
    let fs = &inputs.fs;
    let home = inputs.home.as_deref();
    if !inputs.is_installed(POWERD) {
        return Ok(Some(
            Evidence::file(DPKG_STATUS).with_note(format!("{POWERD} is not installed")),
        ));
    }
    let (path, text) = match units::find(fs, home, POWERD_UNIT)? {
        Unit::Absent => {
            return Ok(Some(
                Unusable::Absent(join(units::PACKAGE_DIR, POWERD_UNIT)).evidence(POWERD_UNIT),
            ));
        }
        Unit::Masked(path) => return Ok(Some(Unusable::Masked(path).evidence(POWERD_UNIT))),
        Unit::Real { path, text } => (path, text),
    };
    if let Err(evidence) = units::wanted(fs, home, WAYLAND_TARGET, POWERD_UNIT)? {
        return Ok(Some(evidence));
    }
    let Some(exec) = units::exec_start(&text) else {
        return Ok(Some(Unusable::NoCommand(path).evidence(POWERD_UNIT)));
    };
    if !units::program_present(fs, exec.program())? {
        return Ok(Some(
            Unusable::NoProgram {
                unit: path,
                line: exec.line,
                program: exec.program().to_owned(),
            }
            .evidence(POWERD_UNIT),
        ));
    }
    Ok(None)
}

/// Whether the X11 session's power plugin runs: required by the session,
/// and its unit usable with its program present.
fn gsd_power(facts: &Facts, info: &SessionInfo) -> Result<Result<(), Evidence>, FsError> {
    if !info.requires(GSD_POWER) {
        return Ok(Err(Evidence::file(info.session_file).with_note(format!(
            "{GSD_POWER} is not in the session's RequiredComponents"
        ))));
    }
    Ok(facts
        .usable(GSD_POWER_UNIT)?
        .map(|_| ())
        .map_err(|u| u.evidence(GSD_POWER_UNIT)))
}

/// The drop-ins of a unit-name folder (`<name>.d`) in the user-unit order:
/// per file name the first, a link to `/dev/null` masking it, applied in
/// file name order.
fn dropins(fs: &RootFs, home: Option<&str>, folder: &str) -> Result<Vec<(String, bool)>, FsError> {
    let mut by_name = std::collections::BTreeMap::new();
    for dir in units::dirs(home) {
        let folder = join(&dir, folder);
        for name in fs.read_dir(&folder)? {
            if !name.ends_with(".conf") || by_name.contains_key(&name) {
                continue;
            }
            let path = join(&folder, &name);
            if units::links_to_null(fs, &path)? {
                by_name.insert(name, (path, true));
            } else if fs.kind(&path)? == FileKind::File {
                by_name.insert(name, (path, false));
            }
        }
    }
    Ok(by_name.into_values().collect())
}

/// Whether the X11 session starts gnome-flashback's idle monitor: a
/// `Wants=` line of the gnome-session target's drop-ins names it, and its
/// unit is usable.
fn idle_monitor(facts: &Facts) -> Result<Result<(), Evidence>, FsError> {
    let wants = dropin_wants(
        &facts.fs,
        facts.home.as_deref(),
        X11_DROPINS,
        IDLE_MONITOR_UNIT,
    )?;
    let Some((dropin, line)) = wants.origin else {
        return Ok(Err(Evidence::file(join(
            units::PACKAGE_DIR,
            &format!("{X11_DROPINS}/session.conf"),
        ))
        .with_note(format!(
            "no Wants={IDLE_MONITOR_UNIT} in the session target's drop-ins"
        ))));
    };
    Ok(match facts.usable(IDLE_MONITOR_UNIT)? {
        Ok(_) => Ok(()),
        Err(Unusable::Absent(_)) => Err(Evidence::file(dropin).at_line(line).with_note(format!(
            "{IDLE_MONITOR_UNIT}, which this line wants, is not installed"
        ))),
        Err(unusable) => Err(unusable.evidence(IDLE_MONITOR_UNIT)),
    })
}

struct DropinWants {
    origin: Option<(String, u32)>,
    sources: Vec<Evidence>,
}

fn dropin_wants(
    fs: &RootFs,
    home: Option<&str>,
    folder: &str,
    unit: &str,
) -> Result<DropinWants, FsError> {
    let mut wants = DropinWants {
        origin: None,
        sources: Vec::new(),
    };
    for (path, masked) in dropins(fs, home, folder)? {
        if masked {
            wants
                .sources
                .push(Evidence::file(&path).with_note("Drop-in is masked"));
            continue;
        }
        let text = fs.read_to_string(&path)?.unwrap_or_default();
        wants.sources.push(Evidence::file(&path));
        let mut section = String::new();
        for (index, line) in text.lines().enumerate() {
            let line = line.trim();
            if line.starts_with('[') && line.ends_with(']') {
                section = line[1..line.len() - 1].to_owned();
                continue;
            }
            if section != "Unit" {
                continue;
            }
            let Some(value) = line.strip_prefix("Wants=") else {
                continue;
            };
            if value.trim().is_empty() {
                wants.origin = None;
                wants.sources.push(
                    Evidence::file(&path)
                        .at_line(index as u32 + 1)
                        .with_note("Empty Wants= resets the dependency list"),
                );
            } else if value.split_whitespace().any(|u| u == unit) {
                wants.origin = Some((path.clone(), index as u32 + 1));
            }
        }
    }
    Ok(wants)
}

/// Whether gnome-flashback's screensaver runs in the X11 session: the
/// session requires gnome-flashback, its unit is usable, and its
/// `screensaver` setting is true. `Err` holds the first thing missing.
pub(crate) fn flashback_component(
    inputs: &Inputs,
    info: &SessionInfo,
) -> Result<Result<(), Evidence>, FsError> {
    if !info.requires(FLASHBACK_COMPONENT) {
        return Ok(Err(Evidence::file(info.session_file).with_note(format!(
            "{FLASHBACK_COMPONENT} is not in the session's RequiredComponents"
        ))));
    }
    Ok(
        units::usable(&inputs.fs, inputs.home.as_deref(), FLASHBACK_UNIT)?
            .map(|_| ())
            .map_err(|unusable| unusable.evidence(FLASHBACK_UNIT)),
    )
}

fn screensaver(facts: &Facts, info: &SessionInfo) -> Result<Result<(), Evidence>, FsError> {
    if let Err(evidence) = flashback_component(&facts.inputs, info)? {
        return Ok(Err(evidence));
    }
    Ok(match facts.flag(info, FLASHBACK, "screensaver") {
        Some((true, _)) => Ok(()),
        Some((false, resolved)) => Err(setting_evidence(&resolved, FLASHBACK, "screensaver")),
        None => Err(Evidence::file(FLASHBACK_SCHEMA)
            .with_note(format!("{FLASHBACK} screensaver is not an installed key"))),
    })
}

/// Evidence for where an effective value comes from: a database path
/// alone, or an override or schema file with its line.
pub(crate) fn setting_evidence(resolved: &Resolved, schema: &str, key: &str) -> Evidence {
    let evidence = Evidence::file(resolved.origin.path())
        .with_note(format!("{schema} {key} = {}", resolved.value.print()));
    match resolved.origin.line() {
        Some(line) => evidence.at_line(line),
        None => evidence,
    }
}

/// Whether an installed powerd predates the lock-before-sleep setting.
fn powerd_before_lock_setting(facts: &Facts) -> bool {
    let Some(installed) = facts.version(POWERD) else {
        return false;
    };
    match (
        Version::parse(installed),
        Version::parse(LOCK_SETTING_VERSION),
    ) {
        (Ok(installed), Ok(boundary)) => installed < boundary,
        _ => false,
    }
}

/// A finding of one session, its first evidence item noted with the kind.
#[allow(clippy::too_many_arguments)]
fn finding(
    id: CheckId,
    severity: Severity,
    session: Session,
    kind: &str,
    message: String,
    mut evidence: Vec<Evidence>,
    class: FixClass,
    fix: impl Into<String>,
) -> Finding {
    if let Some(first) = evidence.first_mut() {
        first.note = Some(kind.to_owned());
    }
    evidence
        .into_iter()
        .fold(Finding::new(id, severity, message), Finding::with_evidence)
        .with_sessions(&[session])
        .with_fix(class, fix)
}

#[cfg(test)]
mod tests;
