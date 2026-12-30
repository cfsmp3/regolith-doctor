//! The session checks: how each Regolith session is assembled before the
//! window manager draws anything (environment, autostart, applications,
//! portals, notifications, polkit, crash reports, input, the compositor,
//! the terminal each launch path opens).
//!
//! Every check works from [`doctor_core::session`]'s model of the
//! sessions that exist: a root with no Regolith session package gives no
//! finding. A finding names every session it affects, one finding per
//! cause, and points at the line responsible.

mod autostart;
mod capture;
mod capture_folders;
mod compositor;
mod cotenants;
mod default_app_lookup;
mod default_apps;
mod dm;
pub(crate) mod duplicate_autostart;
mod env_vars;
#[cfg(test)]
pub(crate) mod fixture;
mod flatpak;
mod gestures;
mod glx;
mod gpu;
mod input;
pub(crate) mod input_methods;
mod keyboard_capture;
mod launch;
mod launcher_pages;
mod location;
mod notification_queue;
pub(crate) mod notify;
mod nvidia;
mod picom_checks;
mod picom_start;
mod portals;
mod radio;
mod recording;
mod screencast;
pub(crate) mod services;
mod ses;
mod terminal;
pub(crate) mod xwayland;

use std::collections::BTreeMap;

pub(crate) use glx::newest_log;

use doctor_core::fix::Proposal;
use doctor_core::registry::CheckRun;
use doctor_core::report::Skipped;
use doctor_core::session::autostart as model_autostart;
use doctor_core::session::{Inputs, SessionModel};
use doctor_core::{
    Area, Check, CheckError, CheckId, CheckInfo, Context, Evidence, Finding, FixClass, Judged,
    Session, Severity,
};

const BOTH: &[Session] = &[Session::I3, Session::Sway];
const I3: &[Session] = &[Session::I3];
const SWAY: &[Session] = &[Session::Sway];

macro_rules! session_checks {
    (@run $run:path, $world:expr, $state:expr) => { $run($world) };
    (@run $run:path, $world:expr, $state:expr, shared) => { $run($world, $state) };
    (@modern) => { false };
    (@modern true) => { true };
    (@system) => { false };
    (@system true) => { true };
    ($($(#[$doc:meta])* $name:ident = $area:ident $number:literal, $sessions:ident, $class:ident, $title:literal, $run:path $(, using $shared:ident)? $(, system: $system:tt)? $(, modern: $modern:tt)? $(, gate: $gate:path)? $(, fixes: $fixes:path)?;)*) => {
        $(
            $(#[$doc])*
            #[derive(Debug, Clone, Copy, Default)]
            pub struct $name;

            impl $name {
                /// The check's id.
                pub const ID: CheckId = CheckId::new(Area::$area, $number);
                /// The fix class of the check.
                pub const FIX_CLASS: FixClass = FixClass::$class;
                const NEEDS_MODERN: bool = session_checks!(@modern $($modern)?);
                const SYSTEM: bool = session_checks!(@system $($system)?);

                fn world(cx: &Context) -> Result<Option<World>, CheckError> {
                    let world = World::read(cx);
                    $(
                        if world.is_err() && !$gate(cx, $sessions) {
                            return Ok(None);
                        }
                    )?
                    world.map(Some)
                }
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

                fn judge(&self, cx: &Context) -> Result<Judged, CheckError> {
                    self.judge_in(cx, &mut CheckRun::default())
                }

                fn judge_in(&self, cx: &Context, _state: &mut CheckRun) -> Result<Judged, CheckError> {
                    let Some(mut world) = Self::world(cx)? else {
                        return Ok(Judged::default());
                    };
                    let unjudged = world.require_modern(Self::NEEDS_MODERN, $sessions);
                    let findings = if world.models.is_empty() && !Self::SYSTEM {
                        Vec::new()
                    } else {
                        session_checks!(@run $run, &world, _state $(, $shared)?)?
                    };
                    Ok(Judged { findings, unjudged })
                }

                $(
                    fn has_file_fixes(&self) -> bool {
                        true
                    }

                    fn fixes(&self, cx: &Context) -> Result<Vec<Proposal>, CheckError> {
                        let Some(mut world) = Self::world(cx)? else {
                            return Ok(Vec::new());
                        };
                        world.require_modern(Self::NEEDS_MODERN, $sessions);
                        if world.models.is_empty() {
                            return Ok(Vec::new());
                        }
                        $fixes(&world)
                    }
                )?
            }
        )*

        /// Every session check, boxed for the registry. The autostart
        /// checks, which share one session model per run, come first; the
        /// location checks, which do too, follow the launcher checks.
        pub fn checks() -> Vec<Box<dyn Check>> {
            let mut checks: Vec<Box<dyn Check>> = vec![$(Box::new($name)),*];
            let capture_end = checks.iter().position(|check| check.info().id == CaptureService::ID)
                .expect("capture service check") + 1;
            checks.splice(capture_end..capture_end, recording::checks());
            let launcher_end = checks.iter().position(|check| check.info().id == XdgInputs::ID)
                .expect("xdg-utils inputs check") + 1;
            checks.splice(launcher_end..launcher_end, location::checks());
            let terminal_end = checks.iter().position(|check| check.info().id == TerminalPaths::ID)
                .expect("terminal launcher check") + 1;
            checks.splice(terminal_end..terminal_end, launcher_pages::checks());
            checks.splice(0..0, autostart::checks());
            let input_end = checks.iter().position(|check| check.info().id == Synaptics::ID)
                .expect("touchpad driver check") + 1;
            checks.splice(input_end..input_end, gestures::checks());
            let refusal = checks.iter().position(|check| check.info().id == EnvironmentOverrides::ID)
                .expect("session environment check") + 1;
            checks.insert(refusal, Box::new(gpu::NvidiaSway));
            checks.extend(keyboard_capture::checks());
            checks.extend(gpu::checks());
            checks
        }
    };
}

session_checks! {
    /// CAP-001: protocol mismatch in a user capture command.
    CaptureProtocol = Cap 1, BOTH, ReportOnly, "Capture tool cannot capture the session's native output", capture::protocol;
    /// CAP-002: missing capture helpers or unsupported invocations.
    CaptureHelpers = Cap 2, BOTH, ReportOnly, "Screenshot binding cannot complete the requested capture", capture::helpers;
    /// CAP-003: screenshot destination errors and differences.
    CaptureFolders = Cap 3, BOTH, ReportOnly, "Screenshot destinations are unusable or differ between sessions", capture_folders::run;
    /// CAP-004: the GNOME Flashback screenshot switch.
    CaptureService = Cap 4, I3, ReportOnly, "GNOME Flashback's screenshot module is disabled", capture::service;
    /// SES-001: session files or programs missing. See `docs/checks/SES-001.md`.
    SessionFiles = Ses 1, BOTH, Guided, "Session cannot start: missing session files or programs", ses::files;
    /// SES-002: environment overrides of session identity or toolkit
    /// backends. See `docs/checks/SES-002.md`.
    EnvironmentOverrides = Ses 2, BOTH, Guided, "User environment overrides the session's identity or toolkit backends", env_vars::overrides, fixes: env_vars::override_fixes;
    /// SES-004: no polkit agent. See `docs/checks/SES-004.md`.
    PolkitAgent = Ses 4, BOTH, Guided, "No polkit agent in the session", ses::polkit, modern: true;
    /// SES-006: the display manager starts another session. See
    /// `docs/checks/SES-006.md`.
    AccountsSession = Ses 6, BOTH, ReportOnly, "The display manager starts another session by default", dm::choice;
    /// SES-008: Regolith state linked into a git checkout. See
    /// `docs/checks/SES-008.md`.
    LinkedState = Ses 8, BOTH, ReportOnly, "Regolith runtime state is a symlink into a version-controlled checkout", ses::linked_state;
    /// SES-009: crash reports of Regolith components. See
    /// `docs/checks/SES-009.md`.
    CrashReports = Ses 9, BOTH, ReportOnly, "Regolith components crashed recently", ses::crashes, modern: true;
    /// SES-010: systemd-oomd may kill the session. See
    /// `docs/checks/SES-010.md`.
    Oomd = Ses 10, BOTH, ReportOnly, "systemd-oomd kills the whole session", ses::oomd;
    /// SES-013: another desktop's programs start in the session. See
    /// `docs/checks/SES-013.md`.
    Cotenants = Ses 13, BOTH, Auto, "Another desktop's programs start in the Regolith session", cotenants::run, modern: true, fixes: cotenants::fixes;
    /// SES-014: the login screen does not list a Regolith session. See
    /// `docs/checks/SES-014.md`.
    LoginOffer = Ses 14, BOTH, ReportOnly, "The login screen does not offer a Regolith session", dm::offer;
    /// SES-015: another display manager starts than the chosen one, or none.
    /// See `docs/checks/SES-015.md`.
    DisplayManagerStart = Ses 15, BOTH, ReportOnly, "The display manager that starts is not the one chosen, or none starts", dm::start;
    /// SES-016: administrator settings the session cannot read.
    UnreadableSettings = Ses 16, BOTH, ReportOnly, "Administrator settings cannot be read", ses::unreadable_settings, modern: true;
    /// SES-017: the sway session needs a working Night Light color plugin.
    NightLight = Ses 17, SWAY, Auto, "Night Light is on but the sway session cannot apply it", services::night_light::run, fixes: services::night_light::fixes;
    /// SES-018: the login keyring and the provider that answers.
    LoginKeyring = Ses 18, BOTH, Auto, "The login keyring stays locked or the wrong provider answers", services::keyring::run, fixes: services::keyring::fixes;
    /// SES-019: the SSH agent the session uses.
    SshAgent = Ses 19, BOTH, Auto, "The session has no working SSH agent or uses a different one", services::ssh::run, fixes: services::ssh::fixes;
    /// SES-020: NetworkManager needs a secret agent.
    NetworkAgent = Ses 20, BOTH, Guided, "No NetworkManager secret agent in the session", services::network::run;
    /// SES-021: Radio key handling has an interruption.
    RadioKeys = Ses 21, BOTH, ReportOnly, "Airplane mode or Bluetooth key has no effect", radio::keys::run;
    /// SES-022: The GNOME rfkill service cannot start cleanly.
    SessionRfkill = Ses 22, BOTH, Guided, "The session's GNOME rfkill service is unavailable", radio::rfkill::run, fixes: radio::rfkill::fixes;
    /// SES-023: Bluetooth power and saved radio state.
    BluetoothPower = Ses 23, BOTH, ReportOnly, "Bluetooth stays off or powers off again", radio::bluetooth::run, system: true;
    /// SES-024: Competing sources of radio state.
    RadioManagers = Ses 24, BOTH, ReportOnly, "Another program also manages the radios", radio::managers::run, system: true;
    /// LNCH-001: programs not on the session's PATH. See
    /// `docs/checks/LNCH-001.md`.
    SessionPath = Lnch 1, BOTH, Guided, "Programs on the user's PATH are not on the session's PATH", launch::path, modern: true, fixes: launch::path_fixes;
    /// LNCH-002: desktop entries the launcher cannot see. See
    /// `docs/checks/LNCH-002.md`.
    HiddenApps = Lnch 2, BOTH, Guided, "Desktop entries the launcher cannot see", launch::apps, modern: true, fixes: launch::apps_fixes;
    /// LNCH-003: ilia schema missing or not compiled. See
    /// `docs/checks/LNCH-003.md`.
    IliaSchema = Lnch 3, BOTH, Guided, "ilia GSettings schema missing or not compiled", launch::schema;
    /// LNCH-004: application folders the session's XDG_DATA_DIRS leaves
    /// out. See `docs/checks/LNCH-004.md`.
    DataDirs = Lnch 4, BOTH, Guided, "Application folders the session's XDG_DATA_DIRS leaves out", launch::data_dirs, modern: true, fixes: launch::data_dirs_fixes;
    /// LNCH-005: which terminal each launch path opens, and the paths
    /// that open nothing, a window that cannot appear, or no new window.
    /// See `docs/checks/LNCH-005.md`.
    TerminalPaths = Lnch 5, BOTH, Guided, "A terminal launch path opens nothing, a window that cannot appear, or no new window", terminal::run, modern: true, fixes: terminal::fixes;
    /// LNCH-010: the browser shortcut cannot launch its predicted application.
    BrowserShortcut = Lnch 10, BOTH, ReportOnly, "The browser shortcut opens nothing", default_apps::browser;
    /// LNCH-011: session-specific defaults and shared overrides of Settings.
    DefaultAppParity = Lnch 11, BOTH, ReportOnly, "A session default differs or masks a Settings choice", default_apps::defaults;
    /// LNCH-012: different application launch outcomes for a media key.
    MediaKeyParity = Lnch 12, BOTH, ReportOnly, "A media key opens different applications across sessions", default_apps::media_keys;
    /// LNCH-013: environment, helpers and mode behind xdg-utils.
    XdgInputs = Lnch 13, BOTH, ReportOnly, "Hidden inputs to xdg-utils change how applications open", default_apps::xdg_inputs;
    /// COMP-001: picom's GLX backend where the renderer of screen 0
    /// cannot carry it. See `docs/checks/COMP-001.md`.
    GlxCompositor = Comp 1, I3, Guided, "GLX compositor on a machine where it misbehaves", glx::run, using shared, modern: true, fixes: glx::fixes;
    /// COMP-002: a second compositor in autostart. See
    /// `docs/checks/COMP-002.md`.
    SecondCompositor = Comp 2, BOTH, Auto, "A second compositor starts from the distribution's autostart", compositor::second, modern: true, fixes: compositor::second_fixes;
    /// COMP-003: compositor configuration where it is not read. See
    /// `docs/checks/COMP-003.md`.
    CompositorConfig = Comp 3, I3, ReportOnly, "User compositor config is stale or in a place that is not read", compositor::config;
    /// COMP-005: picom refuses its startup configuration.
    PicomStart = Comp 5, I3, ReportOnly, "Picom refuses to start with its configuration", picom_checks::startup, using shared, modern: true;
    /// COMP-006: picom aborts at screen lock.
    PicomLock = Comp 6, I3, ReportOnly, "Picom aborts when the screen locks", picom_checks::lock, using shared, modern: true;
    /// COMP-007: installed picom does not honour an option as written.
    PicomOptions = Comp 7, I3, ReportOnly, "Picom ignores or warns about configuration options", picom_checks::options, using shared, modern: true;
    /// COMP-008: home configuration behaves differently on another build.
    PicomPortability = Comp 8, I3, ReportOnly, "Picom configuration differs across Regolith targets", picom_checks::portability, using shared, modern: true;
    /// NOTIF-001: another notification daemon, or none. See
    /// `docs/checks/NOTIF-001.md`.
    NotificationDaemon = Notif 1, BOTH, Guided, "Another notification daemon takes the notifications", notify::daemon, modern: true, fixes: notify::daemon_fixes;
    /// NOTIF-003: candidate daemons incompatible with the session.
    NotificationCompatibility = Notif 3, BOTH, ReportOnly, "No notification daemon can run in the session", notify::compatibility, modern: true;
    /// NOTIF-004: saved Rofication entries that cannot be loaded.
    NotificationQueue = Notif 4, BOTH, Auto, "Rofication cannot load its saved notifications", notification_queue::run, modern: true, fixes: notification_queue::fixes;
    /// NOTIF-005: consumers read Rofication while another daemon owns the name.
    NotificationConsumers = Notif 5, BOTH, ReportOnly, "Notification consumers point at the wrong daemon", notify::consumers, modern: true;
    /// PORT-001: portal configuration picks an absent backend. See
    /// `docs/checks/PORT-001.md`.
    PortalBackend = Port 1, BOTH, Guided, "Portal configuration picks a backend that is not installed", portals::backends, modern: true;
    /// PORT-003: the backend chosen for an interface cannot serve it in
    /// the session. See `docs/checks/PORT-003.md`.
    UnfitBackend = Port 3, BOTH, Guided, "The portal backend chosen for an interface cannot serve it", portals::unfit, modern: true;
    /// PORT-004: xdg-desktop-portal older than 1.17 ignores the portal
    /// configuration. See `docs/checks/PORT-004.md`.
    LegacyFrontend = Port 4, BOTH, Guided, "xdg-desktop-portal older than 1.17 ignores the portal configuration", portals::legacy, modern: true;
    /// PORT-005: the wlr backend's screen-share chooser.
    ScreencastPicker = Port 5, SWAY, ReportOnly, "Screen-share picker is unavailable or bypassed", screencast::run;
    /// KBD-005: input method forced for every session. See
    /// `docs/checks/KBD-005.md`.
    InputMethod = Kbd 5, BOTH, ReportOnly, "Input method forced in a way that breaks typing", env_vars::input_method, modern: true;
    /// KBD-006: an unavailable IBus input source.
    IbusSource = Kbd 6, BOTH, ReportOnly, "An IBus input source cannot type", input_methods::unavailable, modern: true;
    /// KBD-007: the GNOME IBus daemon's startup on X11.
    IbusDaemon = Kbd 7, I3, Guided, "The X11 IBus daemon is missing or starts twice", input_methods::daemon, modern: true, fixes: input_methods::daemon_fixes;
    /// KBD-008: sway's IBus opt-in is off.
    IbusOptIn = Kbd 8, SWAY, ReportOnly, "IBus sources only change the sway keyboard layout", input_methods::opt_in, modern: true;
    /// KBD-009: an explicit launch interferes with the session's input method.
    InputMethodStart = Kbd 9, BOTH, ReportOnly, "An input method launched by hand interferes with typing", input_methods::manual_starts, modern: true;
    /// KBD-010: the sessions use different layout switch keys.
    LayoutSwitchKeys = Kbd 10, SWAY, ReportOnly, "i3 and sway use different layout switch keys", input_methods::layout_switch_keys, modern: true;
    /// INPUT-001: another Xorg driver overrides libinput on touchpads. See
    /// `docs/checks/INPUT-001.md`.
    Synaptics = Input 1, I3, ReportOnly, "Touchpad settings not applied", input::synaptics;
    /// XWL-001: XWayland startup mode and the GNOME settings service.
    XwaylandSettings = Xwl 1, SWAY, ReportOnly, "XWayland mode and GNOME settings", xwayland::settings, modern: true, gate: xwayland::has_installed_session;
    /// XWL-002: X11 applications started without XWayland.
    XwaylandCommands = Xwl 2, SWAY, ReportOnly, "X11 applications started with XWayland disabled", xwayland::commands, modern: true, gate: xwayland::has_installed_session;
    /// XWL-003: competing XSETTINGS managers.
    SecondXsettings = Xwl 3, BOTH, Auto, "A second XSETTINGS manager starts", xwayland::managers, modern: true, gate: xwayland::has_installed_session, fixes: xwayland::manager_fixes;
    /// XWL-004: application resources unreachable from XWayland.
    XwaylandResources = Xwl 4, SWAY, ReportOnly, "X11 applications in sway miss application resources", xwayland::resources, gate: xwayland::has_installed_session;
    /// FLAT-001: a Flatpak application a session starts is not installed
    /// where the start looks. See `docs/checks/FLAT-001.md`.
    FlatpakStarts = Flat 1, BOTH, ReportOnly, "A Flatpak application the session starts is not installed where it looks", flatpak::starts;
    /// FLAT-002: a Flatpak application cannot open a window. See
    /// `docs/checks/FLAT-002.md`.
    FlatpakDisplay = Flat 2, BOTH, ReportOnly, "A Flatpak application cannot open a window in the session", flatpak::display;
    /// FLAT-003: the session's themes do not reach the sandbox. See
    /// `docs/checks/FLAT-003.md`.
    FlatpakLook = Flat 3, BOTH, ReportOnly, "The session's theme is not visible inside a Flatpak sandbox", flatpak::look;
    /// FLAT-004: where Flatpak applications keep their secrets. See
    /// `docs/checks/FLAT-004.md`.
    FlatpakSecrets = Flat 4, BOTH, ReportOnly, "Flatpak applications have no secret store, or a different one than the host", flatpak::secrets;
}

/// The model of every session that exists, read once per check run.
pub(crate) struct World {
    cx: Context,
    pub inputs: Inputs,
    pub models: Vec<SessionModel>,
}

impl World {
    pub(crate) fn read(cx: &Context) -> Result<World, CheckError> {
        let inputs = Inputs::read(cx)?;
        let models = SessionModel::all(&inputs)?;
        Ok(World {
            cx: cx.clone(),
            inputs,
            models,
        })
    }

    fn require_modern(
        &mut self,
        required: bool,
        applies_to: &[Session],
    ) -> Vec<(Session, &'static str)> {
        let mut skipped = Vec::new();
        if required {
            self.models.retain(|model| {
                if model.builtin.is_none() {
                    return true;
                }
                if applies_to.contains(&model.spec.session) {
                    skipped.push((model.spec.session, Skipped::NEEDS_32_SESSION));
                }
                false
            });
        }
        skipped
    }

    fn accepts_session_name(&self, name: &str) -> bool {
        doctor_core::session::dm::is_regolith(name)
            || self
                .models
                .iter()
                .any(|model| model.builtin.is_some() && model.spec.name == name)
    }

    /// Each session's autostart entries.
    pub fn autostart(&self) -> Result<Vec<(Session, Vec<model_autostart::Item>)>, CheckError> {
        self.models
            .iter()
            .map(|m| Ok((m.spec.session, model_autostart::evaluate(&self.inputs, m)?)))
            .collect()
    }
}

/// Findings of one check, grouped by cause: every session a cause shows
/// up in is merged into its finding.
pub(crate) struct Grouped<K: Ord, D> {
    items: BTreeMap<K, (Vec<Session>, D)>,
}

impl<K: Ord, D> Grouped<K, D> {
    pub fn new() -> Self {
        Grouped {
            items: BTreeMap::new(),
        }
    }

    /// Records a cause in a session; the first record's data is kept.
    pub fn add(&mut self, key: K, session: Session, data: D) {
        let entry = self.items.entry(key).or_insert_with(|| (Vec::new(), data));
        if !entry.0.contains(&session) {
            entry.0.push(session);
        }
    }

    /// Every cause with its sessions, sorted, and its data.
    pub fn into_iter(self) -> impl Iterator<Item = (K, Vec<Session>, D)> {
        self.items.into_iter().map(|(key, (mut sessions, data))| {
            sessions.sort_unstable();
            (key, sessions, data)
        })
    }
}

/// A finding with sessions, evidence and one fix proposal.
pub(crate) fn finding(
    id: CheckId,
    severity: Severity,
    sessions: &[Session],
    message: String,
    evidence: Vec<Evidence>,
    class: FixClass,
    fix: impl Into<String>,
) -> Finding {
    evidence
        .into_iter()
        .fold(Finding::new(id, severity, message), Finding::with_evidence)
        .with_sessions(sessions)
        .with_fix(class, fix)
}

/// Evidence at a file, and a line when known.
pub(crate) fn at(path: &str, line: Option<u32>) -> Evidence {
    let mut evidence = Evidence::file(path);
    evidence.line = line;
    evidence
}

/// Session names for messages: `i3`, `sway` or `i3 and sway`.
pub(crate) fn names(sessions: &[Session]) -> String {
    let names: Vec<String> = sessions.iter().map(ToString::to_string).collect();
    names.join(" and ")
}

/// The sessions as a message names them: `the i3 session` or `the i3 and
/// sway sessions`.
pub(crate) fn the_sessions(sessions: &[Session]) -> String {
    let plural = if sessions.len() > 1 { "s" } else { "" };
    format!("the {} session{plural}", names(sessions))
}

/// [`the_sessions`] as a possessive: `the i3 session's` or `the i3 and
/// sway sessions'`.
pub(crate) fn sessions_possessive(sessions: &[Session]) -> String {
    if sessions.len() > 1 {
        format!("the {} sessions'", names(sessions))
    } else {
        format!("the {} session's", names(sessions))
    }
}

/// A path written for a shell profile: `$HOME/…` when it lies under the
/// home.
pub(crate) fn home_relative(home: Option<&str>, dir: &str) -> String {
    match home {
        Some(home) if home != "/" && dir.starts_with(&format!("{home}/")) => {
            format!("$HOME{}", &dir[home.len()..])
        }
        _ => dir.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::fixture::{HOME, builtin, context};

    #[test]
    fn a_builtin_session_does_not_hide_a_modern_sessions_findings() {
        let tree = builtin("0.9.6-1regolith-jammy");
        tree.file(
            &format!("{HOME}/.config/environment.d/60-im.conf"),
            "GTK_IM_MODULE=xim\n",
        );
        let cx = context(&tree);
        let world = World::read(&cx).unwrap();
        assert!(world.accepts_session_name("regolith"));
        assert!(world.accepts_session_name("regolith-sway"));
        tree.file(
            "/usr/share/wayland-sessions/regolith-wayland.desktop",
            "[Desktop Entry]\nName=Regolith\n",
        )
        .file(
            "/var/lib/dpkg/status",
            [
                fixture::package("regolith-session-flashback", "0.9.6-1regolith-jammy"),
                fixture::package("regolith-session-sway", "1.3.1-1regolith-jammy"),
            ]
            .concat(),
        );
        let judged = InputMethod.judge(&cx).unwrap();
        assert_eq!(judged.unjudged, [(Session::I3, "needs-3.2-session")]);
        assert_eq!(judged.findings.len(), 1);
        assert_eq!(judged.findings[0].sessions, [Session::Sway]);
        assert!(judged.findings[0].message.contains("GTK_IM_MODULE=xim"));

        tree.file(
            "/usr/share/xsessions/regolith-x11.desktop",
            "[Desktop Entry]\nName=Regolith\n",
        );
        let world = World::read(&cx).unwrap();
        assert!(!world.accepts_session_name("regolith"));
        assert!(!world.accepts_session_name("regolith-sway"));
    }
    #[test]
    fn infos_match_the_docs() {
        for check in checks() {
            let info = check.info();
            let doc = crate::docs::doc(info.id).unwrap();
            assert!(
                doc.starts_with(&format!("# {}: {}\n", info.id, info.title)),
                "{}",
                info.id
            );
            let class = match info.fix_class {
                FixClass::ReportOnly => "| Fix class | report-only |",
                FixClass::Guided => "| Fix class | guided |",
                FixClass::Auto => "| Fix class | auto |",
            };
            assert!(doc.contains(class), "{}: {class}", info.id);
            assert!(doc.contains("| Status | implemented |"), "{}", info.id);
        }
    }

    #[test]
    fn session_check_ids() {
        let ids: Vec<String> = checks().iter().map(|c| c.info().id.to_string()).collect();
        assert_eq!(
            ids,
            [
                "AUTO-001",
                "AUTO-002",
                "AUTO-003",
                "CAP-001",
                "CAP-002",
                "CAP-003",
                "CAP-004",
                "CAP-005",
                "CAP-006",
                "CAP-007",
                "CAP-008",
                "SES-001",
                "SES-002",
                "SES-003",
                "SES-004",
                "SES-006",
                "SES-008",
                "SES-009",
                "SES-010",
                "SES-013",
                "SES-014",
                "SES-015",
                "SES-016",
                "SES-017",
                "SES-018",
                "SES-019",
                "SES-020",
                "SES-021",
                "SES-022",
                "SES-023",
                "SES-024",
                "LNCH-001",
                "LNCH-002",
                "LNCH-003",
                "LNCH-004",
                "LNCH-005",
                "LNCH-006",
                "LNCH-007",
                "LNCH-008",
                "LNCH-009",
                "LNCH-010",
                "LNCH-011",
                "LNCH-012",
                "LNCH-013",
                "LOC-001",
                "LOC-002",
                "LOC-003",
                "LOC-004",
                "COMP-001",
                "COMP-002",
                "COMP-003",
                "COMP-005",
                "COMP-006",
                "COMP-007",
                "COMP-008",
                "NOTIF-001",
                "NOTIF-003",
                "NOTIF-004",
                "NOTIF-005",
                "PORT-001",
                "PORT-003",
                "PORT-004",
                "PORT-005",
                "KBD-005",
                "KBD-006",
                "KBD-007",
                "KBD-008",
                "KBD-009",
                "KBD-010",
                "INPUT-001",
                "INPUT-010",
                "INPUT-011",
                "INPUT-012",
                "INPUT-013",
                "XWL-001",
                "XWL-002",
                "XWL-003",
                "XWL-004",
                "FLAT-001",
                "FLAT-002",
                "FLAT-003",
                "FLAT-004",
                "XWL-005",
                "XWL-006",
                "XWL-007",
                "GPU-001",
                "GPU-002",
                "GPU-003",
                "GPU-004",
            ]
        );
    }

    #[test]
    fn home_relative_paths() {
        assert_eq!(
            home_relative(Some("/home/user"), "/home/user/bin"),
            "$HOME/bin"
        );
        assert_eq!(
            home_relative(Some("/home/u"), "/home/user/bin"),
            "/home/user/bin"
        );
        assert_eq!(home_relative(None, "/opt/bin"), "/opt/bin");
    }

    #[test]
    fn session_phrases() {
        assert_eq!(the_sessions(&[Session::I3]), "the i3 session");
        assert_eq!(
            the_sessions(&[Session::I3, Session::Sway]),
            "the i3 and sway sessions"
        );
        assert_eq!(sessions_possessive(&[Session::Sway]), "the sway session's");
        assert_eq!(
            sessions_possessive(&[Session::I3, Session::Sway]),
            "the i3 and sway sessions'"
        );
    }
}
