//! The GSettings checks: themes that are not installed and dark mode
//! (LOOK), Regolith's session defaults lost to user values (SES), GNOME
//! and XKB shortcuts on Regolith's keys (KBD), ignored power settings
//! (PWR) and disagreeing scaling (DISP).
//!
//! Every check reads the settings model of [`doctor_core::gsettings`] and
//! judges each installed Regolith session on its own: a session is
//! installed when its session file exists, and only installed sessions are
//! named in findings. A setting matters in a session only when something
//! there reads it ([`Setting::consumed`]). The checks never write: their
//! guided fixes are `gsettings` commands the user runs in the session,
//! with the command that undoes each one.

pub(crate) mod cursor;
pub(crate) mod disp;
pub(crate) mod grabs;
mod kbd;
pub(crate) use grabs::binding_accel;
pub(crate) use kbd::accels;
pub(crate) mod look;
mod pwr;
mod ses;

use std::collections::BTreeSet;

use doctor_core::fix::{Command, Proposal, Reason, Repair};
use doctor_core::gsettings::{Key, Origin, Resolved, Schema, SessionInfo, Settings, sessions};
use doctor_core::gvariant::Value;
use doctor_core::installed::InstalledSet;
use doctor_core::{
    Area, Check, CheckError, CheckId, CheckInfo, Context, Evidence, Finding, FixClass, Session,
    Severity,
};

use crate::desktop::Desktop;

/// Sessions every check of this module concerns.
const SESSIONS: &[Session] = &[Session::I3, Session::Sway];

pub(crate) const INTERFACE: &str = "org.gnome.desktop.interface";
pub(crate) const MEDIA_KEYS: &str = "org.gnome.settings-daemon.plugins.media-keys";
pub(crate) const CUSTOM_KEYBINDING: &str =
    "org.gnome.settings-daemon.plugins.media-keys.custom-keybinding";
pub(crate) const WM_KEYBINDINGS: &str = "org.gnome.desktop.wm.keybindings";
pub(crate) const INPUT_SOURCES: &str = "org.gnome.desktop.input-sources";
pub(crate) const POWER: &str = "org.gnome.settings-daemon.plugins.power";
pub(crate) const SESSION: &str = "org.gnome.desktop.session";
pub(crate) const SCREENSAVER: &str = "org.gnome.desktop.screensaver";
pub(crate) const FLASHBACK: &str = "org.gnome.gnome-flashback";

/// What reads a setting, which decides whether it matters in a session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Setting {
    /// Media keys and custom keybindings.
    MediaKeys,
    /// Window manager keybindings.
    WmKeybindings,
    /// The XKB options of the input sources.
    XkbOptions,
    /// Idle, lock and power settings.
    Power,
    /// GNOME Flashback's own settings.
    Flashback,
    /// The interface scaling factor.
    ScalingFactor,
    /// Anything else, which applications read in any session.
    Other,
}

impl Setting {
    /// The kind of a key.
    pub(crate) fn of(schema: &str, key: &str) -> Setting {
        match (schema, key) {
            (MEDIA_KEYS | CUSTOM_KEYBINDING, _) => Setting::MediaKeys,
            (WM_KEYBINDINGS, _) => Setting::WmKeybindings,
            (INPUT_SOURCES, "xkb-options") => Setting::XkbOptions,
            (POWER, _) | (SESSION, "idle-delay") | (SCREENSAVER, "lock-enabled" | "lock-delay") => {
                Setting::Power
            }
            (FLASHBACK, _) => Setting::Flashback,
            (INTERFACE, "scaling-factor") => Setting::ScalingFactor,
            _ => Setting::Other,
        }
    }

    /// Whether something reads the setting in a session.
    pub(crate) fn consumed(self, session: &SessionInfo, packages: &Packages) -> bool {
        match session.session {
            Session::I3 => match self {
                Setting::MediaKeys => session.requires("org.gnome.SettingsDaemon.MediaKeys"),
                Setting::WmKeybindings | Setting::Flashback => session.requires("gnome-flashback"),
                Setting::XkbOptions => session.requires("org.gnome.SettingsDaemon.Keyboard"),
                Setting::Power => session.requires("org.gnome.SettingsDaemon.Power"),
                Setting::ScalingFactor => session.requires("org.gnome.SettingsDaemon.XSettings"),
                Setting::Other => true,
            },
            _ => match self {
                Setting::MediaKeys | Setting::WmKeybindings | Setting::XkbOptions => {
                    packages.inputd
                }
                Setting::Power => packages.powerd,
                Setting::Flashback | Setting::ScalingFactor => false,
                Setting::Other => true,
            },
        }
    }
}

/// What the installed set says that the checks need.
#[derive(Debug, Clone, Default)]
pub(crate) struct Packages {
    /// Whether `regolith-inputd` is installed.
    pub inputd: bool,
    /// The installed `regolith-inputd`'s version, when it is valid.
    pub inputd_version: Option<doctor_core::version::Version>,
    /// Whether `regolith-powerd` is installed.
    pub powerd: bool,
    /// Files of installed packages whose name begins with `regolith-`.
    pub regolith_files: BTreeSet<String>,
}

impl Packages {
    fn load(cx: &Context) -> Result<Packages, CheckError> {
        let status = doctor_core::installed::read_database(&cx.fs)?.unwrap_or_default();
        let set = InstalledSet::new(&status);
        let has = |name: &str| {
            set.packages()
                .iter()
                .any(|p| !p.foreign && p.name() == name)
        };
        let regolith =
            |p: &doctor_core::installed::Installed<'_>| p.name().starts_with("regolith-");
        let files = set.files(&cx.fs, regolith)?;
        let mut regolith_files = BTreeSet::new();
        for (index, package) in set.packages().iter().enumerate() {
            if !regolith(package) {
                continue;
            }
            for path in files.of(index) {
                regolith_files.insert(files.diversions().locate(path, package.name()).to_owned());
            }
        }
        let inputd_version = set
            .packages()
            .iter()
            .find(|p| !p.foreign && p.name() == "regolith-inputd")
            .and_then(|p| p.version.clone());
        Ok(Packages {
            inputd: has("regolith-inputd"),
            inputd_version,
            powerd: has("regolith-powerd"),
            regolith_files,
        })
    }
}

/// Everything one run of a check reads.
pub(crate) struct World<'a> {
    pub cx: &'a Context,
    pub settings: Settings,
    /// Both sessions, i3 first.
    pub sessions: Vec<SessionInfo>,
    /// The home directory inside the root, if there is one.
    pub home: Option<String>,
    packages: Option<Packages>,
}

impl<'a> World<'a> {
    pub(crate) fn load(cx: &'a Context) -> Result<World<'a>, CheckError> {
        let home = cx
            .home
            .as_ref()
            .map(|h| h.to_string_lossy().trim_end_matches('/').to_owned());
        let settings = Settings::load(&cx.fs, home.as_deref())?;
        Ok(World {
            cx,
            settings,
            sessions: sessions(&cx.fs)?,
            home,
            packages: None,
        })
    }

    /// The same model over a desktop context's GSettings model, for the
    /// display checks that judge resolved settings (DISP-021, DISP-024).
    pub(crate) fn of_desktop(desktop: &mut Desktop<'a>) -> Result<World<'a>, CheckError> {
        Ok(World {
            cx: desktop.cx,
            settings: desktop.take_settings()?,
            sessions: desktop.sessions.clone(),
            home: desktop.home.clone(),
            packages: None,
        })
    }

    /// The installed set, read the first time it is needed.
    pub(crate) fn packages(&mut self) -> Result<&Packages, CheckError> {
        if self.packages.is_none() {
            self.packages = Some(Packages::load(self.cx)?);
        }
        Ok(self.packages.as_ref().expect("just loaded"))
    }

    /// The installed sessions.
    pub(crate) fn installed(&self) -> impl Iterator<Item = &SessionInfo> {
        self.sessions.iter().filter(|s| s.installed)
    }

    /// A non-relocatable schema's key, if both exist.
    pub(crate) fn key(&self, schema: &str, key: &str) -> Option<(&Schema, &Key)> {
        self.settings
            .key(schema, key)
            .filter(|(schema, _)| schema.path.is_some())
    }

    /// The effective value of a non-relocatable key in a session.
    pub(crate) fn resolve(&self, schema: &Schema, key: &Key, session: &SessionInfo) -> Resolved {
        let path = schema.path.as_deref().unwrap_or("/");
        self.settings.resolve(schema, path, key, &session.desktops)
    }

    /// The path of the user's writable database, when there is a home.
    pub(crate) fn user_db(&self) -> Option<&str> {
        self.settings
            .profile
            .user_database()
            .and_then(|db| db.path.as_deref())
    }

    /// Whether the user's writable database holds this key's effective
    /// value.
    pub(crate) fn from_user(resolved: &Resolved) -> bool {
        matches!(resolved.origin, Origin::User { .. })
    }
}

/// Evidence for the layer an effective value comes from: a database path
/// alone, or an override or schema file with its line.
pub(crate) fn origin_evidence(origin: &Origin, note: impl Into<String>) -> Evidence {
    let evidence = Evidence::file(origin.path()).with_note(note);
    match origin.line() {
        Some(line) => evidence.at_line(line),
        None => evidence,
    }
}

/// `schema key = value`, for evidence notes.
pub(crate) fn note(schema: &str, key: &str, value: &Value) -> String {
    format!("{schema} {key} = {}", value.print())
}

/// A word for a POSIX shell: as it is when every character is in
/// `[A-Za-z0-9@%+=:,./_-]`, else in single quotes with `'` written `'\''`.
pub(crate) fn shell_word(word: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "@%+=:,./_-".contains(c);
    if !word.is_empty() && word.chars().all(plain) {
        word.to_owned()
    } else {
        format!("'{}'", word.replace('\'', "'\\''"))
    }
}

/// The schema argument of a command: `SCHEMA`, or `SCHEMA:PATH` for a
/// relocatable schema.
pub(crate) fn schema_arg(schema: &Schema, path: &str) -> String {
    match &schema.path {
        Some(_) => schema.id.clone(),
        None => format!("{}:{path}", schema.id),
    }
}

/// `gsettings set SCHEMA KEY VALUE`.
pub(crate) fn set_command(schema: &Schema, path: &str, key: &str, value: &Value) -> String {
    format!(
        "gsettings set {} {} {}",
        shell_word(&schema_arg(schema, path)),
        shell_word(key),
        shell_word(&value.print())
    )
}

/// `gsettings reset SCHEMA KEY`.
pub(crate) fn reset_command(schema: &Schema, path: &str, key: &str) -> String {
    format!(
        "gsettings reset {} {}",
        shell_word(&schema_arg(schema, path)),
        shell_word(key)
    )
}

/// The command that puts back what the user's database holds for a key
/// now: `gsettings set` with that value, or `gsettings reset` when it
/// holds none (or holds a value `gsettings set` would refuse).
pub(crate) fn undo_command(world: &World<'_>, schema: &Schema, path: &str, key: &Key) -> String {
    restore_command(&world.settings, schema, path, key)
}

/// [`undo_command`] for a settings model of its own.
pub(crate) fn restore_command(
    settings: &Settings,
    schema: &Schema,
    path: &str,
    key: &Key,
) -> String {
    let full = format!("{path}{}", key.name);
    match settings.user_value(&full) {
        Some(value) if key.check_strict(&value).is_ok() => {
            set_command(schema, path, &key.name, &value)
        }
        _ => reset_command(schema, path, &key.name),
    }
}

/// Whether the user cannot change a key: a database locks it, or the
/// profile has no writable database in its first place.
pub(crate) fn is_locked(resolved: &Resolved, world: &World<'_>) -> bool {
    key_is_locked(Some(resolved), &world.settings)
}

pub(crate) fn key_is_locked(resolved: Option<&Resolved>, settings: &Settings) -> bool {
    resolved.is_some_and(|value| value.locked) || !settings.profile.first_writable()
}

/// The repair for a guided fix that is a command: refused as `locked`
/// when the user cannot change the key, else the command and its undo.
pub(crate) fn command_repair(
    resolved: &Resolved,
    world: &World<'_>,
    command: String,
    undo: String,
) -> Repair {
    if is_locked(resolved, world) {
        Repair::Refused(Reason::Locked)
    } else {
        Repair::Command(Command {
            command,
            undo: Some(undo),
        })
    }
}

/// The fix text of a finding for its repair.
pub(crate) fn fix_summary(repair: &Repair, otherwise: &str) -> String {
    match repair {
        Repair::Command(Command {
            command,
            undo: Some(undo),
        }) => format!("Run `{command}` in the session; `{undo}` undoes it."),
        Repair::Command(Command { command, undo: None }) => {
            format!("Run `{command}` in the session.")
        }
        Repair::Refused(Reason::Locked) => {
            "The setting is locked by the administrator; only the administrator's database can change it.".into()
        }
        _ => otherwise.to_owned(),
    }
}

/// Builds a finding with the module's sessions narrowed to `sessions`.
pub(crate) fn finding(
    id: CheckId,
    severity: Severity,
    class: FixClass,
    sessions: &[Session],
    message: String,
    evidence: Vec<Evidence>,
    fix: String,
) -> Finding {
    evidence
        .into_iter()
        .fold(Finding::new(id, severity, message), Finding::with_evidence)
        .with_sessions(sessions)
        .with_fix(class, fix)
}

/// Joins findings that differ only in their sessions.
pub(crate) fn merge(proposals: Vec<Proposal>) -> Vec<Proposal> {
    let mut out: Vec<Proposal> = Vec::new();
    for proposal in proposals {
        let same = out.iter_mut().find(|p| {
            let (a, b) = (&p.finding, &proposal.finding);
            a.id == b.id
                && a.severity == b.severity
                && a.message == b.message
                && a.evidence == b.evidence
                && a.fixes == b.fixes
                && p.repair == proposal.repair
        });
        match same {
            Some(p) => {
                let mut sessions = p.finding.sessions.clone();
                sessions.extend(proposal.finding.sessions.iter().copied());
                p.finding = p.finding.clone().with_sessions(&sessions);
            }
            None => out.push(proposal),
        }
    }
    out
}

/// The name of a session in messages.
pub(crate) fn session_name(session: Session) -> &'static str {
    match session {
        Session::I3 => "i3",
        Session::Sway => "sway",
        Session::Gnome => "GNOME",
    }
}

macro_rules! settings_checks {
    ($($(#[$doc:meta])* $name:ident = $area:ident $number:literal, $scope:expr, $class:ident, $commands:literal, $title:literal, $eval:path;)*) => {
        $(
            $(#[$doc])*
            #[derive(Debug, Clone, Copy, Default)]
            pub struct $name;

            impl $name {
                /// The check's id.
                pub const ID: CheckId = CheckId::new(Area::$area, $number);
            }

            impl Check for $name {
                fn info(&self) -> CheckInfo {
                    CheckInfo {
                        id: Self::ID,
                        title: $title,
                        sessions: $scope,
                        fix_class: FixClass::$class,
                    }
                }

                fn run(&self, cx: &Context) -> Result<Vec<Finding>, CheckError> {
                    Ok(self.fixes(cx)?.into_iter().map(|p| p.finding).collect())
                }

                fn has_commands(&self) -> bool {
                    $commands
                }

                fn fixes(&self, cx: &Context) -> Result<Vec<Proposal>, CheckError> {
                    let mut world = World::load(cx)?;
                    $eval(&mut world)
                }
            }
        )*

        /// Every check of this module, boxed for the registry.
        pub fn checks() -> Vec<Box<dyn Check>> {
            vec![$(Box::new($name)),*]
        }
    };
}

settings_checks! {
    /// DISP-002: DPI and scaling settings that disagree. See
    /// `docs/checks/DISP-002.md`.
    Scaling = Disp 2, SESSIONS, ReportOnly, false, "DPI and scaling settings disagree", disp::evaluate;
    /// KBD-001: a GNOME or XKB shortcut on one of Regolith's keys or on the
    /// combination of a binding. See `docs/checks/KBD-001.md`.
    Shortcuts = Kbd 1, SESSIONS, Guided, true, "A GNOME or XKB shortcut takes a key a binding uses", kbd::evaluate;
    /// LOOK-001: theme names that are not installed. See
    /// `docs/checks/LOOK-001.md`.
    MissingTheme = Look 1, SESSIONS, Guided, true, "Theme, icon theme or cursor theme that is not installed", look::evaluate_missing;
    /// LOOK-003: a dark theme without `prefer-dark`. See
    /// `docs/checks/LOOK-003.md`.
    DarkMode = Look 3, SESSIONS, Guided, true, "Dark mode does not reach GTK4 and libadwaita apps", look::evaluate_dark;
    /// LOOK-009: user seat cursor lines overridden by regolith-inputd.
    SeatCursor = Look 9, &[Session::Sway], Guided, true, "Inputd overrides a sway seat cursor", cursor::seat;
    /// LOOK-010: X cursor resources disagree with GNOME's settings.
    CursorResources = Look 10, SESSIONS, ReportOnly, false, "X cursor resources disagree with GNOME's settings", cursor::resources::evaluate;
    /// LOOK-011: cursor environment settings differ from GNOME's choice.
    CursorEnvironment = Look 11, SESSIONS, ReportOnly, false, "Cursor environment settings differ from GNOME's choice", cursor::environment::evaluate;
    /// LOOK-012: names and sizes unavailable in the cursor theme.
    CursorCoverage = Look 12, SESSIONS, ReportOnly, false, "Cursor theme names and sizes are unavailable", cursor::assets::evaluate;
    /// PWR-002: idle and power settings that are ignored. See
    /// `docs/checks/PWR-002.md`.
    IgnoredPower = Pwr 2, SESSIONS, ReportOnly, false, "Idle, blank and suspend configured in a way that is ignored or doubled", pwr::evaluate;
    /// SES-007: Regolith's session defaults lost to user values. See
    /// `docs/checks/SES-007.md`.
    LostDefaults = Ses 7, SESSIONS, Guided, true, "Regolith's session defaults lost to user values", ses::evaluate;
}

#[cfg(test)]
mod tests;
