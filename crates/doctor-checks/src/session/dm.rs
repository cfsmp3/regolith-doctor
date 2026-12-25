//! The display manager's checks, on [`doctor_core::session::dm`]'s model:
//! SES-014 (the login screen does not offer a Regolith session), SES-015
//! (the display manager that starts is not the chosen one, or none starts)
//! and SES-006 (the display manager starts another session by default).
//!
//! Each finding's first evidence note is its kind word. The model is read
//! on dpkg and rpm systems alike. Fedora's GDM is judged on roots whose
//! os-release `ID` is `fedora`; GDM on another rpm system cannot be told.
//! When the display manager that starts cannot be told (and on rpm systems
//! when it is another display manager), SES-006 keeps its AccountsService
//! rule ([`ses::accounts`]) and SES-014 reports nothing.

use doctor_core::installed::PackageSystem;
use doctor_core::session::dm::{
    self, Accounts, CHOSEN, Disabled, DisplayServer, Gdm, Kind, LINK, LightDm, PACKAGES,
    RPM_PACKAGES, Remembered, SDDM_SERVER_PATH, SYSTEMD_PATH, Sddm, SddmState, SessionFile,
    SessionKind, SlickChoice, Starter, Types,
};
use doctor_core::session::programs;
use doctor_core::session::{SessionType, Spec, read_passwd};
use doctor_core::{CheckError, Evidence, Finding, Session, Severity};

use super::ses::{self, dm_path, environment_path, missing_launchers};
use super::{AccountsSession, DisplayManagerStart, LoginOffer, World, at, finding, the_sessions};

/// The display manager as far as the doctor can tell.
enum Determined {
    /// GDM, as its installed build configures it.
    Gdm(Gdm),
    /// LightDM, with its layered configuration.
    LightDm(LightDm),
    /// SDDM, with its layered configuration.
    Sddm(Sddm),
    /// Another display manager.
    Other,
    /// Nothing starts, or the doctor cannot tell what does.
    Unknown,
}

fn determine(world: &World) -> Result<Determined, CheckError> {
    let inputs = &world.inputs;
    let fs = &inputs.fs;
    Ok(match Starter::read(fs)?.kind() {
        Some(Kind::Gdm) => match Gdm::read_for(fs, &inputs.installed, inputs.system)? {
            Some(gdm) => Determined::Gdm(gdm),
            None => Determined::Unknown,
        },
        Some(Kind::LightDm) => Determined::LightDm(LightDm::read_for(fs, inputs.system)?),
        Some(Kind::Sddm) => Determined::Sddm(Sddm::read(
            fs,
            inputs.system,
            inputs.installed.get("sddm").map(String::as_str),
        )?),
        Some(Kind::Other) if inputs.system == PackageSystem::Dpkg => Determined::Other,
        Some(Kind::Other) | None => Determined::Unknown,
    })
}

/// Every installed session.
fn installed(world: &World) -> Vec<Session> {
    world.models.iter().map(|m| m.spec.session).collect()
}

/// Evidence with only a note.
fn note(text: impl Into<String>) -> Evidence {
    Evidence::default().with_note(text)
}

/// SES-015.
pub(super) fn start(world: &World) -> Result<Vec<Finding>, CheckError> {
    let inputs = &world.inputs;
    if inputs.system == PackageSystem::Rpm {
        return rpm_start(world);
    }
    let fs = &inputs.fs;
    let sessions = installed(world);
    let fix_none = "Point display-manager.service at the display manager to start: `sudo dpkg-reconfigure` the display manager package (gdm3 or lightdm) and pick it.";
    let present: Vec<&str> = PACKAGES
        .iter()
        .copied()
        .filter(|p| inputs.is_installed(p))
        .collect();
    let made = |severity: Severity, message: String, evidence: Vec<Evidence>, fix: &str| {
        finding(
            DisplayManagerStart::ID,
            severity,
            &sessions,
            message,
            evidence,
            DisplayManagerStart::FIX_CLASS,
            fix,
        )
    };
    let out = match Starter::read(fs)? {
        Starter::NoLink if !present.is_empty() => vec![made(
            Severity::Warning,
            format!(
                "No display manager starts: {LINK} does not exist, although {} is installed, so the machine boots to a text console",
                present.join(", ")
            ),
            vec![at(LINK, None).with_note("none")],
            fix_none,
        )],
        Starter::Masked { target } if !present.is_empty() => vec![made(
            Severity::Warning,
            format!(
                "No display manager starts: {LINK} is masked (it links to /dev/null), although {} is installed, so the machine boots to a text console",
                present.join(", ")
            ),
            vec![at(LINK, None).with_note("none"), note(target)],
            "Unmask display-manager.service and pick the display manager to start: `sudo dpkg-reconfigure` the display manager package (gdm3 or lightdm).",
        )],
        Starter::Dangling { target } => vec![made(
            Severity::Error,
            format!(
                "{LINK} leads to {target}, which is missing, so no display manager starts and the machine boots to a black screen or a text console"
            ),
            vec![at(LINK, None).with_note("missing"), note(target)],
            fix_none,
        )],
        Starter::Unit {
            target,
            name,
            program: Some((program, _)),
            present: false,
            ..
        } => {
            let mut evidence = vec![at(LINK, None).with_note("missing")];
            evidence.extend(target.map(note));
            vec![made(
                Severity::Error,
                format!(
                    "{LINK} selects {name}, whose program {program} is missing, so no display manager starts and the machine boots to a black screen or a text console"
                ),
                evidence,
                fix_none,
            )]
        }
        Starter::Unit {
            target,
            name,
            present: true,
            ..
        } => match dm::chosen_unit(fs)? {
            Some(chosen) if chosen != name => {
                let mut evidence = vec![at(LINK, None).with_note("mismatch")];
                evidence.extend(target.map(note));
                evidence.push(at(CHOSEN, Some(1)));
                vec![made(
                    Severity::Warning,
                    format!(
                        "{LINK} starts {name}, but {CHOSEN} chooses {chosen}; the next configure of gdm3 or lightdm points the link at {chosen} and another login screen appears"
                    ),
                    evidence,
                    "Make the two agree: `sudo dpkg-reconfigure` the display manager package and pick the one to keep.",
                )]
            }
            _ => Vec::new(),
        },
        _ => Vec::new(),
    };
    Ok(out)
}

/// SES-015 on rpm systems. Each display manager package presets its unit on
/// first install and Fedora's preset enables them all, so the first one
/// installed owns the link; presetting or enabling another unit fails while
/// the link exists, and `systemctl enable --force` is what moves it.
/// Removing the linked package deletes the link. With no
/// `/etc/X11/default-display-manager`, there is nothing to disagree with.
fn rpm_start(world: &World) -> Result<Vec<Finding>, CheckError> {
    let inputs = &world.inputs;
    let sessions = installed(world);
    let present: Vec<(&str, &str)> = RPM_PACKAGES
        .iter()
        .copied()
        .filter(|(package, _)| inputs.is_installed(package))
        .collect();
    let packages = present
        .iter()
        .map(|(package, _)| *package)
        .collect::<Vec<_>>()
        .join(", ");
    // The unit of the first installed display manager package, else the
    // unit the link names.
    let fix = |named: &str| {
        let unit = present.first().map_or(named, |(_, unit)| unit);
        format!(
            "Point display-manager.service at the display manager to start: `sudo systemctl enable --force {unit}`. A plain `systemctl enable` or `systemctl preset` leaves an existing link alone."
        )
    };
    let made = |severity: Severity, message: String, evidence: Vec<Evidence>, fix: String| {
        finding(
            DisplayManagerStart::ID,
            severity,
            &sessions,
            message,
            evidence,
            DisplayManagerStart::FIX_CLASS,
            fix,
        )
    };
    let base = |target: &str| target.rsplit('/').next().unwrap_or_default().to_owned();
    let out = match Starter::read(&inputs.fs)? {
        Starter::NoLink if !present.is_empty() => vec![made(
            Severity::Warning,
            format!(
                "No display manager starts: {LINK} does not exist, although {packages} is installed, so the machine boots to a text console; Fedora's preset links only the first display manager installed, and erasing the linked one leaves the others unlinked"
            ),
            vec![at(LINK, None).with_note("none")],
            fix(""),
        )],
        Starter::Masked { target } if !present.is_empty() => vec![made(
            Severity::Warning,
            format!(
                "No display manager starts: {LINK} is masked (it links to /dev/null), although {packages} is installed, so the machine boots to a text console"
            ),
            vec![at(LINK, None).with_note("none"), note(target)],
            fix(""),
        )],
        Starter::Dangling { target } => {
            let fix = fix(&base(&target));
            vec![made(
                Severity::Error,
                format!(
                    "{LINK} leads to {target}, which is missing, so no display manager starts and the machine boots to a black screen or a text console"
                ),
                vec![at(LINK, None).with_note("missing"), note(target)],
                fix,
            )]
        }
        Starter::Unit {
            target,
            name,
            program: Some((program, _)),
            present: false,
            ..
        } => {
            let mut evidence = vec![at(LINK, None).with_note("missing")];
            evidence.extend(target.map(note));
            vec![made(
                Severity::Error,
                format!(
                    "{LINK} selects {name}, whose program {program} is missing, so no display manager starts and the machine boots to a black screen or a text console"
                ),
                evidence,
                fix(&name),
            )]
        }
        _ => Vec::new(),
    };
    Ok(out)
}

/// The kind of session file a session type uses, in GDM's terms.
fn gdm_kind(kind: SessionType) -> SessionKind {
    match kind {
        SessionType::X11 => SessionKind::X11,
        SessionType::Wayland => SessionKind::Wayland,
    }
}

/// SES-014.
pub(super) fn offer(world: &World) -> Result<Vec<Finding>, CheckError> {
    match determine(world)? {
        Determined::Gdm(gdm) => gdm_offer(world, &gdm),
        Determined::LightDm(lightdm) => lightdm_offer(world, &lightdm),
        Determined::Sddm(sddm) => sddm_offer(world, &sddm),
        Determined::Other | Determined::Unknown => Ok(Vec::new()),
    }
}

/// The name of a session type.
fn type_name(kind: SessionKind) -> &'static str {
    match kind {
        SessionKind::Wayland => "Wayland",
        SessionKind::X11 => "X11",
    }
}

/// One SES-014 warning about one session.
fn not_offered(session: Session, name: &str, why: String, evidence: Vec<Evidence>) -> Finding {
    finding(
        LoginOffer::ID,
        Severity::Warning,
        &[session],
        format!("The login screen does not offer the {name} session ({session}): {why}"),
        evidence,
        LoginOffer::FIX_CLASS,
        "Remove the setting or file named in the evidence, or install what it says is missing, so that the session is listed at the next login.",
    )
}

/// A `tryexec` finding, unless SES-001 already reports that launcher.
fn try_exec_finding(
    world: &World,
    session: Session,
    name: &str,
    file: &SessionFile,
    who: &str,
) -> Result<Option<Finding>, CheckError> {
    let Some((program, line)) = &file.try_exec else {
        return Ok(None);
    };
    let spec = world
        .models
        .iter()
        .find(|m| m.spec.session == session)
        .map(|m| m.spec)
        .expect("an installed session");
    if missing_launchers(world, spec)?.contains(program) {
        return Ok(None);
    }
    Ok(Some(not_offered(
        session,
        name,
        format!(
            "{} sets TryExec={program}, which {who} cannot find",
            file.path
        ),
        vec![at(&file.path, Some(*line)).with_note("tryexec")],
    )))
}

fn gdm_offer(world: &World, gdm: &Gdm) -> Result<Vec<Finding>, CheckError> {
    let fs = &world.inputs.fs;
    let Some(types) = gdm.types(fs)? else {
        return Ok(Vec::new());
    };
    let dirs = gdm.session_dirs(&types.offered);
    let mut out = Vec::new();
    for model in &world.models {
        let spec = model.spec;
        if gdm.has_menu() {
            out.extend(gdm_menu_offer(world, gdm, &types, spec)?);
            continue;
        }
        let found = Gdm::find(fs, &dirs, spec.name)?;
        if let Some(file) = &found {
            if Gdm::is_session(fs, file)? {
                continue;
            }
        }
        let kind = gdm_kind(spec.kind);
        if let Some(reason) = types.disabled.get(&kind) {
            out.push(gdm_type_disabled(gdm, kind, reason, spec));
            continue;
        }
        let Some(file) = found else {
            // No session file at all: SES-001's.
            continue;
        };
        if let Some(line) = file.hidden {
            out.push(not_offered(
                spec.session,
                spec.name,
                format!("GDM finds {} first, and it sets Hidden=true", file.path),
                vec![at(&file.path, Some(line)).with_note("hidden")],
            ));
            continue;
        }
        if let Some(f) = try_exec_finding(world, spec.session, spec.name, &file, "GDM's PATH")? {
            out.push(f);
        }
    }
    if gdm.modern() {
        for key in ["WaylandEnable", "PreferredDisplayServer"] {
            let Some(a) = gdm.assignment(key) else {
                continue;
            };
            out.push(finding(
                LoginOffer::ID,
                Severity::Info,
                &installed(world),
                format!(
                    "{key}={} in {} has no effect: GDM {} always offers Wayland sessions and no longer reads {key}",
                    a.value, a.path, gdm.major
                ),
                vec![at(&a.path, Some(a.line)).with_note("no-effect")],
                LoginOffer::FIX_CLASS,
                format!("Remove the line from {}; use XorgEnable to turn X11 sessions off.", a.path),
            ));
        }
    }
    Ok(out)
}

/// A `type-disabled` finding: GDM does not offer the session's type.
fn gdm_type_disabled(gdm: &Gdm, kind: SessionKind, reason: &Disabled, spec: &Spec) -> Finding {
    let type_name = type_name(kind);
    let (why, evidence) = match reason {
        Disabled::Key(key, a) => (
            format!(
                "GDM {} has no {type_name} sessions because {}:{} sets {key}={}",
                gdm.major, a.path, a.line, a.value
            ),
            at(&a.path, Some(a.line)),
        ),
        Disabled::Program(program) => (
            format!(
                "GDM {} has no {type_name} sessions because {program} is not installed",
                gdm.major
            ),
            at(program, None),
        ),
    };
    not_offered(
        spec.session,
        spec.name,
        why,
        vec![evidence.with_note("type-disabled")],
    )
}

/// SES-014 for one session on GDM 46 and later, whose login screen shows
/// libgdm's session menu: the session's type must be offered, and the
/// earliest copy of its name in the menu's directories must neither set
/// `NoDisplay` or `Hidden` to a GLib true nor name a `TryExec` GDM cannot
/// find. A dropped earliest copy hides the session even when a later
/// directory holds a good one. The daemon's own lookup (SES-006) does not
/// consult `NoDisplay`.
fn gdm_menu_offer(
    world: &World,
    gdm: &Gdm,
    types: &Types,
    spec: &Spec,
) -> Result<Option<Finding>, CheckError> {
    let fs = &world.inputs.fs;
    let kind = gdm_kind(spec.kind);
    if let Some(reason) = types.disabled.get(&kind) {
        return Ok(Some(gdm_type_disabled(gdm, kind, reason, spec)));
    }
    let dirs = gdm.menu_dirs(kind, &types.offered);
    let Some(file) = Gdm::menu_copy(fs, &dirs, spec.name)? else {
        // No copy at all: SES-001's.
        return Ok(None);
    };
    if let Some((key, value, line)) = file.menu_dropped() {
        return Ok(Some(not_offered(
            spec.session,
            spec.name,
            format!(
                "GDM {}'s session menu takes {} first, and it sets {key}={value}, so the menu drops the session",
                gdm.major, file.path
            ),
            vec![at(&file.path, Some(line)).with_note("hidden")],
        )));
    }
    let search: Vec<String> = SYSTEMD_PATH.iter().map(|d| (*d).to_owned()).collect();
    if file.try_exec_resolves(fs, &search)? {
        return Ok(None);
    }
    try_exec_finding(world, spec.session, spec.name, &file, "GDM's PATH")
}

/// The SDDM greeter's `PATH`: the one `/etc/environment` sets, else the
/// effective `[Users] DefaultPath`.
fn sddm_path(world: &World, sddm: &Sddm) -> Result<Vec<String>, CheckError> {
    Ok(environment_path(world)?.unwrap_or_else(|| sddm.default_path()))
}

/// SES-014 under SDDM. For each session the first rule that applies
/// decides: `type-disabled` (the X server SDDM would run is not
/// executable, and the session or the login screen itself needs it),
/// `not-in-directories` (no effective `SessionDir` entry of its type holds
/// it, while a built-in one does), `hidden` (`Hidden` or `NoDisplay` is the
/// word `true`), then `tryexec` (left to SES-001 when it reports the
/// launcher).
fn sddm_offer(world: &World, sddm: &Sddm) -> Result<Vec<Finding>, CheckError> {
    let fs = &world.inputs.fs;
    let path = sddm_path(world, sddm)?;
    let (server_kind, server_kind_at) = sddm.display_server();
    let (server, server_at) = sddm.server_path();
    let systemd: Vec<String> = SYSTEMD_PATH.iter().map(|d| (*d).to_owned()).collect();
    let server_runs = programs::resolve(fs, &server, Some(&systemd))?.may_exist();
    let mut out = Vec::new();
    for model in &world.models {
        let spec = model.spec;
        let kind = gdm_kind(spec.kind);
        let type_name = type_name(kind);
        let login_screen_needs_x = server_kind != DisplayServer::Wayland;
        if !server_runs && (login_screen_needs_x || kind == SessionKind::X11) {
            let (server_text, evidence) = match server_at {
                Some(a) => (
                    format!("ServerPath={} ({}:{})", a.value, a.path, a.line),
                    at(&a.path, Some(a.line)),
                ),
                None => (
                    format!("its built-in X server {SDDM_SERVER_PATH}"),
                    at(SDDM_SERVER_PATH, None),
                ),
            };
            let why = if login_screen_needs_x {
                let setting = match server_kind_at {
                    Some(a) => format!("DisplayServer={} ({}:{})", a.value, a.path, a.line),
                    None => "its built-in DisplayServer".to_owned(),
                };
                format!(
                    "SDDM's login screen runs on X11 ({setting}) and needs {server_text}, which is not an executable file"
                )
            } else {
                format!(
                    "every {type_name} session SDDM starts runs {server_text}, which is not an executable file"
                )
            };
            out.push(not_offered(
                spec.session,
                spec.name,
                why,
                vec![evidence.with_note("type-disabled")],
            ));
            continue;
        }
        let Some(file) = sddm.session_file(fs, kind, spec.name)? else {
            let (_, dirs_at) = sddm.session_dirs(kind);
            let file_name = format!("{}.desktop", spec.name);
            let mut builtin = None;
            for dir in Sddm::builtin_dirs(kind) {
                let candidate = doctor_core::session::join(dir, &file_name);
                if SessionFile::read_readable(fs, &candidate)?.is_some() {
                    builtin = Some(candidate);
                    break;
                }
            }
            // A file in no directory at all is SES-001's.
            if let (Some(file), Some(a)) = (builtin, dirs_at) {
                out.push(not_offered(
                    spec.session,
                    spec.name,
                    format!(
                        "SDDM's {type_name} SessionDir={} ({}:{}) holds no {file_name}, so {file} is not read",
                        a.value, a.path, a.line
                    ),
                    vec![at(&a.path, Some(a.line)).with_note("not-in-directories")],
                ));
            }
            continue;
        };
        if let Some((key, value, line)) = file.sddm_hidden() {
            out.push(not_offered(
                spec.session,
                spec.name,
                format!(
                    "SDDM takes {} for the session, and it sets {key}={value}, so the greeter leaves it out",
                    file.path
                ),
                vec![at(&file.path, Some(line)).with_note("hidden")],
            ));
            continue;
        }
        if !file.try_exec_resolves(fs, &path)? {
            out.extend(try_exec_finding(
                world,
                spec.session,
                spec.name,
                &file,
                "SDDM's greeter PATH",
            )?);
        }
    }
    Ok(out)
}

fn lightdm_offer(world: &World, lightdm: &LightDm) -> Result<Vec<Finding>, CheckError> {
    let fs = &world.inputs.fs;
    let path = dm_path(world)?;
    let (dirs, dirs_at) = lightdm.sessions_directory();
    let mut out = Vec::new();
    'sessions: for model in &world.models {
        let spec = model.spec;
        let candidates = lightdm.candidates(fs, spec.name)?;
        for file in &candidates {
            if LightDm::listed(fs, file, &path)? {
                continue 'sessions;
            }
        }
        if candidates.is_empty() {
            let dir = spec.session_file.rsplit_once('/').map_or("/", |(d, _)| d);
            if dirs.iter().any(|d| d == dir) || !fs.exists(spec.session_file)? {
                continue;
            }
            let Some(a) = dirs_at else {
                continue;
            };
            out.push(not_offered(
                spec.session,
                spec.name,
                format!(
                    "LightDM's sessions-directory={} ({}:{}) leaves out {dir}, where {} is",
                    a.value, a.path, a.line, spec.session_file
                ),
                vec![at(&a.path, Some(a.line)).with_note("not-in-directories")],
            ));
            continue;
        }
        for file in &candidates {
            if !file.valid || file.name.is_none() {
                continue;
            }
            let shadow = file
                .hidden
                .map(|l| ("Hidden", l))
                .or(file.no_display.map(|l| ("NoDisplay", l)));
            if let Some((key, line)) = shadow {
                out.push(not_offered(
                    spec.session,
                    spec.name,
                    format!(
                        "{} sets {key}=true, so the greeter leaves it out",
                        file.path
                    ),
                    vec![at(&file.path, Some(line)).with_note("hidden")],
                ));
                continue 'sessions;
            }
            if let Some(f) =
                try_exec_finding(world, spec.session, spec.name, file, "the greeter's PATH")?
            {
                out.push(f);
                continue 'sessions;
            }
        }
    }
    Ok(out)
}

/// SES-006.
pub(super) fn choice(world: &World) -> Result<Vec<Finding>, CheckError> {
    match determine(world)? {
        Determined::Gdm(gdm) => gdm_choice(world, &gdm),
        Determined::LightDm(lightdm) => lightdm_choice(world, &lightdm),
        Determined::Sddm(sddm) => sddm_choice(world, &sddm),
        Determined::Other => Ok(Vec::new()),
        Determined::Unknown => ses::accounts(world),
    }
}

/// SES-006 under SDDM. Autologin for the checked user decides first: the
/// `[Autologin] Session` (else `[Last] Session`) file, which must exist and
/// set `Exec`. The daemon starts it before any greeter, so the greeter's
/// list (`Hidden`, `TryExec`, even an empty list) does not matter there.
/// Otherwise the greeter preselects the listed session whose path is the
/// state file's `[Last] Session`, else the first listed one. An empty list
/// leaves the reasons to SES-014.
fn sddm_choice(world: &World, sddm: &Sddm) -> Result<Vec<Finding>, CheckError> {
    let fs = &world.inputs.fs;
    let Some(user) = &world.inputs.user else {
        return Ok(Vec::new());
    };
    let Some(state) = SddmState::read(fs, &read_passwd(fs)?)? else {
        return Ok(Vec::new());
    };
    let last = state.last.as_ref();
    if sddm.autologin_user().is_some_and(|a| a.value == user.name) {
        let named = sddm
            .autologin_session()
            .filter(|a| !a.value.is_empty())
            .or(last);
        if let Some(a) = named {
            if let Some(file) = sddm.autologin_file(fs, &a.value)?.filter(|f| f.exec) {
                let name = session_name(&file.path);
                if world.accepts_session_name(&name) {
                    return Ok(Vec::new());
                }
                return Ok(vec![starts_another(
                    world,
                    format!(
                        "SDDM logs {} in automatically to {name} ({}), the session {}:{} names",
                        user.name, file.path, a.path, a.line
                    ),
                    vec![at(&a.path, Some(a.line)).with_note("default")],
                )]);
            }
        }
    }
    let listed = sddm.list(fs, &sddm_path(world, sddm)?)?;
    let Some(first) = listed.first() else {
        return Ok(Vec::new());
    };
    if let Some(a) = last {
        if let Some(chosen) = listed.iter().find(|l| l.file.path == a.value) {
            if world.accepts_session_name(&chosen.name) {
                return Ok(Vec::new());
            }
            return Ok(vec![starts_another(
                world,
                format!(
                    "SDDM preselects {} for {}: the last login used it ({}:{})",
                    chosen.name, user.name, a.path, a.line
                ),
                vec![at(&a.path, Some(a.line)).with_note("remembered")],
            )]);
        }
    }
    if world.accepts_session_name(&first.name) {
        return Ok(Vec::new());
    }
    let (why, evidence) = match last {
        Some(a) => (
            format!(
                "[Last] Session={} ({}:{}) is no listed session's path",
                a.value, a.path, a.line
            ),
            vec![
                at(&a.path, Some(a.line)).with_note("fallback"),
                at(&first.file.path, None),
            ],
        ),
        None => (
            format!("{} remembers no last session", state.path),
            vec![at(&first.file.path, None).with_note("fallback")],
        ),
    };
    Ok(vec![starts_another(
        world,
        format!(
            "SDDM preselects {} ({}) for {}: {why}, so the greeter takes the first session of its list",
            first.name, first.file.path, user.name
        ),
        evidence,
    )])
}

/// The name a session file's path gives.
fn session_name(path: &str) -> String {
    let base = path.rsplit('/').next().unwrap_or_default();
    base.strip_suffix(".desktop").unwrap_or(base).to_owned()
}

/// One SES-006 finding.
fn starts_another(world: &World, message: String, evidence: Vec<Evidence>) -> Finding {
    let sessions = installed(world);
    finding(
        AccountsSession::ID,
        Severity::Info,
        &sessions,
        format!("{message}, not {}", the_sessions(&sessions)),
        evidence,
        AccountsSession::FIX_CLASS,
        "Pick a Regolith session in the display manager's session menu at the next login.",
    )
}

/// Evidence at a remembered value, with a kind word.
fn remembered_at(r: &Remembered, kind: &str) -> Evidence {
    at(&r.path, Some(r.line)).with_note(kind)
}

fn gdm_choice(world: &World, gdm: &Gdm) -> Result<Vec<Finding>, CheckError> {
    let fs = &world.inputs.fs;
    let Some(user) = &world.inputs.user else {
        return Ok(Vec::new());
    };
    let accounts = Accounts::read(fs, &user.name)?;
    if accounts == Accounts::Unreadable {
        return Ok(Vec::new());
    }
    let Some(types) = gdm.types(fs)? else {
        return Ok(Vec::new());
    };
    let dirs = gdm.session_dirs(&types.offered);
    let remembered = accounts.session();
    if let Some(r) = remembered {
        if Gdm::session(fs, &dirs, &r.name)?.is_some() {
            if world.accepts_session_name(&r.name) {
                return Ok(Vec::new());
            }
            return Ok(vec![starts_another(
                world,
                format!(
                    "GDM starts {} for {}, the session AccountsService remembers",
                    r.name, user.name
                ),
                vec![remembered_at(r, "remembered")],
            )]);
        }
    }
    let Some(file) = gdm.fallback(fs, &dirs)? else {
        return Ok(Vec::new());
    };
    let name = session_name(&file.path);
    if world.accepts_session_name(&name) {
        return Ok(Vec::new());
    }
    let why = match remembered {
        Some(r) => format!(
            "the session AccountsService remembers, {}, is not on the login screen",
            r.name
        ),
        None => "no session is remembered".to_owned(),
    };
    let order = if gdm.ubuntu {
        "ubuntu, then gnome, then the first session name"
    } else {
        "gnome, then the first session name"
    };
    let mut evidence = Vec::new();
    match remembered {
        Some(r) => {
            evidence.push(remembered_at(r, "fallback"));
            evidence.push(at(&file.path, None));
        }
        None => evidence.push(at(&file.path, None).with_note("fallback")),
    }
    Ok(vec![starts_another(
        world,
        format!(
            "GDM starts {name} for {}: {why}, so it falls back to {order}",
            user.name
        ),
        evidence,
    )])
}

/// Whether the configured greeter is slick-greeter.
fn is_slick_greeter(world: &World, greeter: Option<&str>) -> Result<bool, CheckError> {
    let fs = &world.inputs.fs;
    let Some(greeter) = greeter.filter(|g| !g.is_empty()) else {
        return Ok(false);
    };
    if greeter == "slick-greeter" {
        return Ok(true);
    }
    let path = format!("/usr/share/xgreeters/{greeter}.desktop");
    if let Some(end) = fs.canonical(&path)? {
        if end
            .file_name()
            .is_some_and(|n| n == "slick-greeter.desktop")
        {
            return Ok(true);
        }
    }
    if let Some(bytes) = fs.read(&path)? {
        let keys = doctor_core::session::desktop::KeyFile::parse(&bytes);
        let program = keys
            .string("Exec")
            .and_then(|e| doctor_core::session::desktop::exec_program(&e));
        if program.is_some_and(|p| p.rsplit('/').next() == Some("slick-greeter")) {
            return Ok(true);
        }
    }
    Ok(false)
}

fn lightdm_choice(world: &World, lightdm: &LightDm) -> Result<Vec<Finding>, CheckError> {
    let inputs = &world.inputs;
    let fs = &inputs.fs;
    let Some(user) = &inputs.user else {
        return Ok(Vec::new());
    };
    let remembered: Option<Remembered> = if inputs.is_installed("accountsservice") {
        match Accounts::read(fs, &user.name)? {
            Accounts::Unreadable => return Ok(Vec::new()),
            accounts => accounts.xsession().cloned(),
        }
    } else {
        match dm::dmrc(fs, &doctor_core::session::join(&user.home, ".dmrc"))? {
            Some(r) => Some(r),
            None => dm::dmrc(fs, &dm::dmrc_cache_path(&user.name))?,
        }
    };
    let (user_session, user_session_at) = lightdm.user_session();
    let name = remembered
        .as_ref()
        .map_or(user_session.clone(), |r| r.name.clone());
    // The line that gave the name: the remembered value, or the
    // user-session assignment (none for the built-in default).
    let source = match &remembered {
        Some(r) => Some((r.path.clone(), r.line)),
        None => user_session_at.map(|a| (a.path.clone(), a.line)),
    };
    let what = match &remembered {
        Some(r) if r.path.starts_with("/var/lib/AccountsService") => {
            format!("the session AccountsService remembers ({})", r.name)
        }
        Some(r) => format!("the session {} remembers ({})", r.path, r.name),
        None => match user_session_at {
            Some(a) => format!("user-session={} ({}:{})", a.value, a.path, a.line),
            None => format!("LightDM's built-in default user-session, {user_session}"),
        },
    };
    let given_kind = if remembered.is_some() {
        "remembered"
    } else {
        "default"
    };
    let first = |kind: &str, file: &str| match &source {
        Some((path, line)) => at(path, Some(*line)).with_note(kind),
        None => at(file, None).with_note(kind),
    };
    let greeter = lightdm.greeter().map(|a| a.value.clone());
    let slick_version = inputs.installed.get("slick-greeter").cloned();
    let named_slick = is_slick_greeter(world, greeter.as_deref()).unwrap_or(false);
    let slick = if inputs.system == PackageSystem::Rpm {
        // Fedora's slick-greeter package names itself in its own
        // `90-slick-greeter.conf`; the greeter is slick-greeter when the
        // configuration names it, or names no greeter while the package is
        // installed.
        let unnamed = greeter.as_deref().unwrap_or_default().is_empty();
        (named_slick || (unnamed && slick_version.is_some()))
            .then(|| slick_version.clone().unwrap_or_default())
    } else {
        slick_version.filter(|_| named_slick)
    };
    if let Some(version) = slick {
        return Ok(match dm::slick_greeter_choice(fs, &version, &name)? {
            SlickChoice::Given(chosen) => {
                if world.accepts_session_name(&chosen) {
                    return Ok(Vec::new());
                }
                let file = ["/usr/share/xsessions", "/usr/share/wayland-sessions"]
                    .iter()
                    .map(|d| format!("{d}/{chosen}.desktop"))
                    .find(|p| fs.exists(p).unwrap_or(false))
                    .unwrap_or_default();
                vec![starts_another(
                    world,
                    format!(
                        "slick-greeter preselects {chosen} for {}: {what}",
                        user.name
                    ),
                    vec![first(given_kind, &file)],
                )]
            }
            SlickChoice::Listed(chosen, file) => {
                if world.accepts_session_name(&chosen) {
                    return Ok(Vec::new());
                }
                let mut evidence = vec![first("fallback", &file)];
                if source.is_some() {
                    evidence.push(at(&file, None));
                }
                vec![starts_another(
                    world,
                    format!(
                        "slick-greeter preselects {chosen} for {}: {what} has no session file, so slick-greeter {version} takes the first session of its built-in list",
                        user.name
                    ),
                    evidence,
                )]
            }
            SlickChoice::Nothing => Vec::new(),
        });
    }
    let Some(file) = lightdm.daemon_session(fs, &name)? else {
        return Ok(Vec::new());
    };
    if world.accepts_session_name(&name) {
        return Ok(Vec::new());
    }
    Ok(vec![starts_another(
        world,
        format!(
            "LightDM starts {name} ({}) for {}: {what}",
            file.path, user.name
        ),
        vec![first(given_kind, &file.path)],
    )])
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use doctor_core::testutil::TempTree;
    use doctor_core::{Check, Context, FixClass, RootFs};

    use super::*;

    #[test]
    fn display_managers_recognize_remembered_builtin_sessions() {
        for (tree, account_key) in [
            (gdm("50.0-1ubuntu1"), "Session"),
            (lightdm(&[("accountsservice", "23.13.9")]), "XSession"),
            (system(&[]), "XSession"),
        ] {
            tree.file(
                LIGHTDM_CONF,
                "[LightDM]\nsessions-directory=/usr/share/xsessions:/usr/share/wayland-sessions\n",
            );
            desktop(
                &tree,
                "/usr/share/xsessions/regolith.desktop",
                "Exec=/usr/bin/regolith-session\n",
            );
            desktop(
                &tree,
                "/usr/share/wayland-sessions/regolith-sway.desktop",
                "Exec=/usr/bin/gnome-session --builtin --session=regolith-wayland\n",
            );
            for name in ["regolith", "regolith-sway"] {
                tree.file(ACCOUNTS, format!("[User]\n{account_key}={name}\n"));
                let findings = run(&AccountsSession, &tree);
                assert!(only(&findings).message.contains(name), "{findings:?}");
            }
            for path in [X11, WAYLAND] {
                std::fs::remove_file(tree.path(path)).unwrap();
            }
            for name in ["regolith", "regolith-sway"] {
                tree.file(ACCOUNTS, format!("[User]\n{account_key}={name}\n"));
                assert!(run(&AccountsSession, &tree).is_empty(), "{name}");
            }
        }
    }

    #[test]
    fn the_greeter_checks_the_builtin_desktop_entry() {
        let tree = gdm("50.0-1ubuntu1");
        let path = "/usr/share/xsessions/regolith.desktop";
        std::fs::remove_file(tree.path(X11)).unwrap();
        desktop(&tree, path, "Exec=/usr/bin/regolith-session\n");
        assert!(run(&LoginOffer, &tree).is_empty());

        desktop(&tree, path, "Exec=/usr/bin/regolith-session\nHidden=true\n");
        let findings = run(&LoginOffer, &tree);
        let finding = only(&findings);
        assert_eq!(finding.sessions, [Session::I3]);
        assert_eq!(finding.evidence[0].path.as_deref(), Some(path));
        assert!(finding.message.contains("Hidden=true"), "{finding:?}");
    }
    const GDM_UNIT: &str = "/usr/lib/systemd/system/gdm3.service";
    const LIGHTDM_UNIT: &str = "/usr/lib/systemd/system/lightdm.service";
    const ACCOUNTS: &str = "/var/lib/AccountsService/users/lee";
    const DMRC: &str = "/home/lee/.dmrc";
    const CACHE: &str = "/var/cache/lightdm/dmrc/lee.dmrc";
    const LIGHTDM_CONF: &str = "/etc/lightdm/lightdm.conf";
    const X11: &str = "/usr/share/xsessions/regolith-x11.desktop";
    const WAYLAND: &str = "/usr/share/wayland-sessions/regolith-wayland.desktop";
    const UBUNTU: &str = "/usr/share/wayland-sessions/ubuntu.desktop";
    const GNOME: &str = "/usr/share/wayland-sessions/gnome.desktop";
    const XFCE: &str = "/usr/share/xsessions/xfce.desktop";
    const BUILTIN: &str = "/usr/share/xsessions/lightdm-xsession.desktop";

    fn program(tree: &TempTree, path: &str) {
        tree.file(path, "");
        std::fs::set_permissions(tree.path(path), std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn desktop(tree: &TempTree, path: &str, extra: &str) {
        tree.file(path, format!("[Desktop Entry]\nName=Desktop\n{extra}"));
    }

    fn system(packages: &[(&str, &str)]) -> TempTree {
        let tree = TempTree::new();
        let mut status = String::new();
        for (name, version) in [
            ("regolith-session-flashback", "1.0"),
            ("regolith-session-sway", "1.0"),
        ]
        .into_iter()
        .chain(packages.iter().copied())
        {
            use std::fmt::Write as _;
            writeln!(
                status,
                "Package: {name}\nStatus: install ok installed\nArchitecture: amd64\nVersion: {version}\n"
            )
            .unwrap();
        }
        tree.file("/var/lib/dpkg/status", status)
            .file("/etc/os-release", "ID=ubuntu\nVERSION_CODENAME=resolute\n")
            .file("/etc/passwd", "lee:x:1000:1000:Lee:/home/lee:/bin/sh\n")
            .dir("/home/lee");
        desktop(&tree, X11, "");
        desktop(&tree, WAYLAND, "");
        tree
    }

    fn manager(tree: &TempTree, unit: &str, executable: &str) {
        tree.file(unit, format!("[Service]\nExecStart={executable}\n"))
            .link(LINK, unit)
            .file(CHOSEN, format!("{executable}\n"));
        program(tree, executable);
    }

    fn gdm(version: &str) -> TempTree {
        let tree = system(&[("gdm3", version)]);
        manager(&tree, GDM_UNIT, "/usr/sbin/gdm3");
        program(&tree, "/usr/bin/Xorg");
        program(&tree, "/usr/bin/Xwayland");
        tree
    }

    fn lightdm(extra: &[(&str, &str)]) -> TempTree {
        let mut packages = vec![("lightdm", "1.32.0")];
        packages.extend_from_slice(extra);
        let tree = system(&packages);
        manager(&tree, LIGHTDM_UNIT, "/usr/sbin/lightdm");
        tree
    }

    fn context(tree: &TempTree) -> Context {
        let mut cx = Context::new(RootFs::new(tree.root()).unwrap());
        cx.user = Some("lee".to_owned());
        cx
    }

    fn run(check: &impl Check, tree: &TempTree) -> Vec<Finding> {
        check.run(&context(tree)).unwrap()
    }

    fn finding_is(
        row: &Finding,
        id: &str,
        severity: Severity,
        facts: &[&str],
        evidence: &[Evidence],
    ) {
        assert_eq!(row.id.to_string(), id);
        assert_eq!(row.severity, severity);
        for word in facts {
            assert!(
                row.message.contains(word),
                "{}: missing {word}",
                row.message
            );
        }
        assert_eq!(row.evidence, evidence, "{}", row.message);
        assert_eq!(row.fixes.len(), 1);
        assert_eq!(row.fixes[0].class, FixClass::ReportOnly);
    }

    fn only(rows: &[Finding]) -> &Finding {
        let [row] = rows else {
            panic!("expected one finding, got {rows:?}");
        };
        row
    }

    #[test]
    fn installed_manager_without_a_link_and_masked_link() {
        let tree = system(&[("lightdm", "1.32.0")]);
        let rows = run(&DisplayManagerStart, &tree);
        finding_is(
            only(&rows),
            "SES-015",
            Severity::Warning,
            &["does not exist", "lightdm is installed"],
            &[at(LINK, None).with_note("none")],
        );
        assert_eq!(rows[0].sessions, [Session::I3, Session::Sway]);
        tree.link(LINK, "/dev/null");
        finding_is(
            only(&run(&DisplayManagerStart, &tree)),
            "SES-015",
            Severity::Warning,
            &["masked", "/dev/null"],
            &[at(LINK, None).with_note("none"), note("/dev/null")],
        );
        assert!(run(&DisplayManagerStart, &system(&[])).is_empty());
    }

    #[test]
    fn dangling_unit_and_missing_daemon_have_distinct_evidence() {
        let tree = system(&[("lightdm", "1.32.0")]);
        tree.link(LINK, LIGHTDM_UNIT);
        let evidence = [at(LINK, None).with_note("missing"), note(LIGHTDM_UNIT)];
        finding_is(
            only(&run(&DisplayManagerStart, &tree)),
            "SES-015",
            Severity::Error,
            &[LIGHTDM_UNIT, "which is missing"],
            &evidence,
        );
        tree.file(LIGHTDM_UNIT, "[Service]\nExecStart=/usr/sbin/lightdm\n");
        finding_is(
            only(&run(&DisplayManagerStart, &tree)),
            "SES-015",
            Severity::Error,
            &[
                "lightdm.service",
                "whose program /usr/sbin/lightdm is missing",
            ],
            &evidence,
        );
    }

    #[test]
    fn startup_mismatch_cites_the_raw_link_and_chosen_line() {
        let tree = gdm("50.0-1ubuntu1");
        tree.file(CHOSEN, "/usr/sbin/lightdm\n/usr/sbin/gdm3\n");
        finding_is(
            only(&run(&DisplayManagerStart, &tree)),
            "SES-015",
            Severity::Warning,
            &[
                "starts gdm3.service",
                "chooses lightdm.service",
                "next configure",
            ],
            &[
                at(LINK, None).with_note("mismatch"),
                note(GDM_UNIT),
                at(CHOSEN, Some(1)),
            ],
        );
    }

    #[test]
    fn sddm_with_a_matching_unit_and_no_x_server_reports_disabled_session_types() {
        let tree = system(&[("sddm", "0.21.0")]);
        manager(
            &tree,
            "/usr/lib/systemd/system/sddm.service",
            "/usr/bin/sddm",
        );
        tree.file(ACCOUNTS, "[User]\nXSession=plasma\n");
        assert!(run(&DisplayManagerStart, &tree).is_empty());
        let rows = run(&LoginOffer, &tree);
        assert_eq!(rows.len(), 2, "{rows:?}");
        for row in &rows {
            finding_is(
                row,
                "SES-014",
                Severity::Warning,
                &["/usr/bin/X", "not an executable file"],
                &[at("/usr/bin/X", None).with_note("type-disabled")],
            );
        }
        assert!(run(&AccountsSession, &tree).is_empty());
    }

    #[test]
    fn legacy_gdm_uses_runtime_values_and_requires_display_servers() {
        let tree = gdm("46.2-1ubuntu1");
        let runtime = "/run/gdm3/custom.conf";
        tree.file("/etc/gdm3/custom.conf", "[daemon]\nWaylandEnable=true\n")
            .file(runtime, "[daemon]\nWaylandEnable=false\n");
        std::fs::remove_file(tree.path("/usr/bin/Xorg")).unwrap();
        let rows = run(&LoginOffer, &tree);
        assert_eq!(rows.len(), 2);
        finding_is(
            &rows[0],
            "SES-014",
            Severity::Warning,
            &["GDM 46", "X11", "Xorg is not installed"],
            &[at("/usr/bin/Xorg", None).with_note("type-disabled")],
        );
        finding_is(
            &rows[1],
            "SES-014",
            Severity::Warning,
            &["GDM 46", "WaylandEnable=false"],
            &[at(runtime, Some(2)).with_note("type-disabled")],
        );
        assert_eq!(rows[0].sessions, [Session::I3]);
        assert_eq!(rows[1].sessions, [Session::Sway]);
        tree.file(runtime, "[daemon]\nPreferredDisplayServer=legacy-xorg\n");
        assert!(run(&LoginOffer, &tree).is_empty());
        assert!(run(&AccountsSession, &tree).is_empty());
    }

    #[test]
    fn modern_gdm_reports_obsolete_keys_and_uses_the_x_server_alias() {
        let tree = gdm("1:50.0-1ubuntu1");
        let config = "/etc/gdm3/custom.conf";
        tree.file(
            config,
            "[daemon]\nWaylandEnable=false\nPreferredDisplayServer=xorg\n",
        );
        std::fs::remove_file(tree.path("/usr/bin/Xorg")).unwrap();
        std::fs::remove_file(tree.path("/usr/bin/Xwayland")).unwrap();
        program(&tree, "/usr/bin/X");
        let rows = run(&LoginOffer, &tree);
        assert_eq!(rows.len(), 2);
        for (row, key, line) in [
            (&rows[0], "WaylandEnable=false", 2),
            (&rows[1], "PreferredDisplayServer=xorg", 3),
        ] {
            finding_is(
                row,
                "SES-014",
                Severity::Info,
                &[key, "GDM 50 always offers Wayland"],
                &[at(config, Some(line)).with_note("no-effect")],
            );
            assert_eq!(row.sessions, [Session::I3, Session::Sway]);
        }
        tree.file(config, "[daemon]\nXorgEnable=false\n");
        finding_is(
            only(&run(&LoginOffer, &tree)),
            "SES-014",
            Severity::Warning,
            &["X11", "XorgEnable=false"],
            &[at(config, Some(2)).with_note("type-disabled")],
        );
    }

    #[test]
    fn gdm_finds_the_greeter_copy_before_the_regular_desktop_file() {
        let tree = gdm("50.0-1ubuntu1");
        let shadow = "/usr/share/gdm/greeter/wayland-sessions/regolith-wayland.desktop";
        desktop(&tree, shadow, "Hidden=true\n");
        finding_is(
            only(&run(&LoginOffer, &tree)),
            "SES-014",
            Severity::Warning,
            &[shadow, "first", "Hidden=true"],
            &[at(shadow, Some(3)).with_note("hidden")],
        );
        desktop(&tree, shadow, "NoDisplay=true\n");
        finding_is(
            only(&run(&LoginOffer, &tree)),
            "SES-014",
            Severity::Warning,
            &[shadow, "first", "NoDisplay=true"],
            &[at(shadow, Some(3)).with_note("hidden")],
        );
        desktop(&tree, shadow, "TryExec=missing-launcher\n");
        finding_is(
            only(&run(&LoginOffer, &tree)),
            "SES-014",
            Severity::Warning,
            &["TryExec=missing-launcher", "GDM's PATH"],
            &[at(shadow, Some(3)).with_note("tryexec")],
        );
        std::fs::remove_file(tree.path(shadow)).unwrap();
        desktop(&tree, WAYLAND, "TryExec=missing-launcher\n");
        assert!(
            run(&LoginOffer, &tree).is_empty(),
            "SES-001 owns the missing launcher"
        );
    }

    #[test]
    fn gdm_leaves_a_missing_desktop_file_to_the_session_file_check() {
        let tree = gdm("50.0-1ubuntu1");
        std::fs::remove_file(tree.path(WAYLAND)).unwrap();
        assert!(run(&LoginOffer, &tree).is_empty());
    }

    #[test]
    fn gdm_remembers_session_over_xsession_and_accepts_regolith() {
        let tree = gdm("50.0-1ubuntu1");
        desktop(&tree, UBUNTU, "");
        tree.file(
            ACCOUNTS,
            "[User]\nXSession=regolith-wayland\nSession=ubuntu\n",
        );
        finding_is(
            only(&run(&AccountsSession, &tree)),
            "SES-006",
            Severity::Info,
            &["GDM starts ubuntu for lee", "AccountsService remembers"],
            &[at(ACCOUNTS, Some(3)).with_note("remembered")],
        );
        tree.file(
            ACCOUNTS,
            "[User]\nXSession=ubuntu\nSession=regolith-wayland\n",
        );
        assert!(run(&AccountsSession, &tree).is_empty());
    }

    #[test]
    fn gdm_falls_back_in_distro_order_and_cites_what_was_remembered() {
        let tree = gdm("50.0-1ubuntu1");
        desktop(&tree, UBUNTU, "");
        desktop(&tree, GNOME, "");
        tree.file(ACCOUNTS, "[User]\nSession=vanished\n");
        finding_is(
            only(&run(&AccountsSession, &tree)),
            "SES-006",
            Severity::Info,
            &["GDM starts ubuntu", "vanished", "ubuntu, then gnome"],
            &[
                at(ACCOUNTS, Some(2)).with_note("fallback"),
                at(UBUNTU, None),
            ],
        );
        let tree = gdm("48.0-1");
        desktop(&tree, UBUNTU, "");
        desktop(&tree, GNOME, "");
        finding_is(
            only(&run(&AccountsSession, &tree)),
            "SES-006",
            Severity::Info,
            &[
                "GDM starts gnome",
                "no session is remembered",
                "gnome, then the first session name",
            ],
            &[at(GNOME, None).with_note("fallback")],
        );
    }

    #[test]
    fn gdm_choice_is_quiet_without_another_usable_session_or_known_user() {
        let tree = gdm("50.0-1ubuntu1");
        assert!(
            run(&AccountsSession, &tree).is_empty(),
            "fallback is Regolith"
        );
        std::fs::remove_file(tree.path(X11)).unwrap();
        std::fs::remove_file(tree.path(WAYLAND)).unwrap();
        assert!(
            run(&AccountsSession, &tree).is_empty(),
            "no session can start"
        );
        desktop(&tree, UBUNTU, "");
        assert!(
            AccountsSession
                .run(&Context::new(RootFs::new(tree.root()).unwrap()))
                .unwrap()
                .is_empty(),
            "no user can be identified",
        );
    }

    #[test]
    fn lightdm_cites_the_sessions_directory_when_it_omits_wayland() {
        let tree = lightdm(&[]);
        tree.file(
            LIGHTDM_CONF,
            "[LightDM]\nsessions-directory=/usr/share/xsessions\n",
        );
        finding_is(
            only(&run(&LoginOffer, &tree)),
            "SES-014",
            Severity::Warning,
            &["sessions-directory=/usr/share/xsessions", WAYLAND],
            &[at(LIGHTDM_CONF, Some(2)).with_note("not-in-directories")],
        );
        std::fs::remove_file(tree.path(WAYLAND)).unwrap();
        assert!(
            run(&LoginOffer, &tree).is_empty(),
            "SES-001 owns absent desktop files"
        );
    }

    #[test]
    fn lightdm_uses_visible_duplicates_and_reports_hidden_or_no_display() {
        let tree = lightdm(&[]);
        let duplicate = "/usr/share/lightdm/sessions/regolith-x11.desktop";
        desktop(&tree, duplicate, "NoDisplay=true\n");
        assert!(run(&LoginOffer, &tree).is_empty());
        std::fs::remove_file(tree.path(X11)).unwrap();
        for key in ["NoDisplay", "Hidden"] {
            desktop(&tree, duplicate, &format!("{key}=true\n"));
            finding_is(
                only(&run(&LoginOffer, &tree)),
                "SES-014",
                Severity::Warning,
                &[&format!("{key}=true"), "the greeter leaves it out"],
                &[at(duplicate, Some(3)).with_note("hidden")],
            );
        }
        tree.file(duplicate, "[Desktop Entry]\nNoDisplay=true\n");
        assert!(
            run(&LoginOffer, &tree).is_empty(),
            "a nameless file has no hidden entry to report"
        );
    }

    #[test]
    fn lightdm_tryexec_uses_the_greeter_path() {
        let tree = lightdm(&[]);
        let duplicate = "/usr/share/lightdm/sessions/regolith-x11.desktop";
        desktop(&tree, duplicate, "TryExec=session-wrapper\n");
        std::fs::remove_file(tree.path(X11)).unwrap();
        finding_is(
            only(&run(&LoginOffer, &tree)),
            "SES-014",
            Severity::Warning,
            &["TryExec=session-wrapper", "the greeter's PATH"],
            &[at(duplicate, Some(3)).with_note("tryexec")],
        );
        tree.file("/etc/environment", "PATH=/opt/session/bin:/usr/bin\n");
        program(&tree, "/opt/session/bin/session-wrapper");
        assert!(run(&LoginOffer, &tree).is_empty());
    }

    #[test]
    fn lightdm_checks_other_omissions_after_the_session_file_check_owns_tryexec() {
        let tree = lightdm(&[]);
        let duplicate = "/usr/share/lightdm/sessions/regolith-x11.desktop";
        desktop(&tree, duplicate, "TryExec=missing-launcher\n");
        desktop(&tree, X11, "TryExec=missing-launcher\n");
        assert!(run(&LoginOffer, &tree).is_empty());
        desktop(&tree, X11, "Hidden=true\n");
        desktop(&tree, duplicate, "TryExec=other-launcher\n");
        finding_is(
            only(&run(&LoginOffer, &tree)),
            "SES-014",
            Severity::Warning,
            &["TryExec=other-launcher", duplicate],
            &[at(duplicate, Some(3)).with_note("tryexec")],
        );
    }

    #[test]
    fn lightdm_uses_accountsservice_xsession_instead_of_session_or_dmrc() {
        let tree = lightdm(&[("accountsservice", "23.13.9")]);
        desktop(&tree, XFCE, "Hidden=true\nTryExec=missing\n");
        desktop(&tree, BUILTIN, "");
        tree.file(DMRC, "[Desktop]\nSession=regolith-x11\n").file(
            ACCOUNTS,
            "[User]\nSession=regolith-wayland\nXSession=xfce\n",
        );
        finding_is(
            only(&run(&AccountsSession, &tree)),
            "SES-006",
            Severity::Info,
            &["LightDM starts xfce", XFCE, "AccountsService remembers"],
            &[at(ACCOUNTS, Some(3)).with_note("remembered")],
        );
        tree.file(ACCOUNTS, "[User]\nSession=xfce\nXSession=\n");
        finding_is(
            only(&run(&AccountsSession, &tree)),
            "SES-006",
            Severity::Info,
            &["LightDM starts lightdm-xsession", "built-in default"],
            &[at(BUILTIN, None).with_note("default")],
        );
    }

    #[test]
    fn lightdm_prefers_home_dmrc_then_the_cached_value() {
        let tree = lightdm(&[]);
        desktop(&tree, XFCE, "");
        tree.file(DMRC, "[Desktop]\nSession=regolith-x11\n")
            .file(CACHE, "[Desktop]\nSession=xfce\n");
        assert!(run(&AccountsSession, &tree).is_empty());
        std::fs::remove_file(tree.path(DMRC)).unwrap();
        finding_is(
            only(&run(&AccountsSession, &tree)),
            "SES-006",
            Severity::Info,
            &["LightDM starts xfce", CACHE, "remembers"],
            &[at(CACHE, Some(2)).with_note("remembered")],
        );
        tree.file(CACHE, "[Desktop]\nSession=missing\n");
        assert!(
            run(&AccountsSession, &tree).is_empty(),
            "the daemon has no matching session"
        );
    }

    #[test]
    fn lightdm_without_an_identified_user_makes_no_choice_finding() {
        let tree = lightdm(&[]);
        desktop(&tree, XFCE, "");
        tree.file(LIGHTDM_CONF, "[Seat:*]\nuser-session=xfce\n");
        assert!(!run(&AccountsSession, &tree).is_empty());
        let cx = Context::new(RootFs::new(tree.root()).unwrap());
        assert!(AccountsSession.run(&cx).unwrap().is_empty());
    }

    #[test]
    fn absent_greeter_desktop_file_uses_the_lightdm_daemon_choice() {
        let tree = lightdm(&[("slick-greeter", "2.2.5")]);
        desktop(&tree, XFCE, "");
        tree.file(
            LIGHTDM_CONF,
            "[Seat:*]\ngreeter-session=missing\nuser-session=xfce\n",
        );
        finding_is(
            only(&run(&AccountsSession, &tree)),
            "SES-006",
            Severity::Info,
            &["LightDM starts xfce", "user-session=xfce"],
            &[at(LIGHTDM_CONF, Some(3)).with_note("default")],
        );
    }

    #[test]
    fn lightdm_cites_the_winning_seat_assignment() {
        let tree = lightdm(&[]);
        let drop_in = "/etc/lightdm/lightdm.conf.d/90-seat.conf";
        desktop(&tree, XFCE, "");
        tree.file(
            "/usr/share/lightdm/lightdm.conf.d/50-dist.conf",
            "[Seat:*]\nuser-session=regolith-x11\n",
        )
        .file(drop_in, "[Seat:seat?]\nuser-session=xfce\n")
        .file(LIGHTDM_CONF, "[Seat:seat1]\nuser-session=other\n");
        finding_is(
            only(&run(&AccountsSession, &tree)),
            "SES-006",
            Severity::Info,
            &["LightDM starts xfce", "user-session=xfce", drop_in],
            &[at(drop_in, Some(2)).with_note("default")],
        );
    }

    #[test]
    fn slick_greeter_uses_the_given_name_when_its_file_exists() {
        let tree = lightdm(&[("slick-greeter", "2.2.5")]);
        let greeter = "/usr/share/xgreeters/custom.desktop";
        desktop(&tree, greeter, "Exec=/usr/sbin/slick-greeter --debug\n");
        desktop(&tree, XFCE, "");
        tree.file(
            LIGHTDM_CONF,
            "[Seat:*]\ngreeter-session=custom\nuser-session=xfce\n",
        );
        finding_is(
            only(&run(&AccountsSession, &tree)),
            "SES-006",
            Severity::Info,
            &["slick-greeter preselects xfce", "user-session=xfce"],
            &[at(LIGHTDM_CONF, Some(3)).with_note("default")],
        );
        tree.file(DMRC, "[Desktop]\nSession=regolith-x11\n");
        assert!(run(&AccountsSession, &tree).is_empty());
        desktop(&tree, greeter, "Exec=/usr/sbin/lightdm-gtk-greeter\n");
        std::fs::remove_file(tree.path(DMRC)).unwrap();
        finding_is(
            only(&run(&AccountsSession, &tree)),
            "SES-006",
            Severity::Info,
            &["LightDM starts xfce"],
            &[at(LIGHTDM_CONF, Some(3)).with_note("default")],
        );
    }

    #[test]
    fn slick_greeter_fallback_cites_the_lost_assignment_and_replacement() {
        let tree = lightdm(&[("slick-greeter", "2.2.5")]);
        tree.file(LIGHTDM_CONF, "[Seat:*]\ngreeter-session=custom\n")
            .link(
                "/usr/share/xgreeters/custom.desktop",
                "slick-greeter.desktop",
            );
        desktop(&tree, "/usr/share/xgreeters/slick-greeter.desktop", "");
        tree.file(DMRC, "[Desktop]\nSession=vanished\n");
        assert!(
            run(&AccountsSession, &tree).is_empty(),
            "no session from the list is installed"
        );
        desktop(&tree, XFCE, "");
        finding_is(
            only(&run(&AccountsSession, &tree)),
            "SES-006",
            Severity::Info,
            &["slick-greeter preselects xfce", "vanished", "built-in list"],
            &[at(DMRC, Some(2)).with_note("fallback"), at(XFCE, None)],
        );
        std::fs::remove_file(tree.path(DMRC)).unwrap();
        tree.file(LIGHTDM_CONF, "[Seat:*]\ngreeter-session=slick-greeter\n");
        finding_is(
            only(&run(&AccountsSession, &tree)),
            "SES-006",
            Severity::Info,
            &["slick-greeter preselects xfce", "built-in default"],
            &[at(XFCE, None).with_note("fallback")],
        );
    }

    #[test]
    fn unreadable_accountsservice_does_not_guess_a_session() {
        for tree in [
            gdm("50.0-1ubuntu1"),
            lightdm(&[("accountsservice", "23.13.9")]),
        ] {
            desktop(&tree, UBUNTU, "");
            desktop(&tree, XFCE, "");
            tree.file(ACCOUNTS, "[User]\nXSession=xfce\n");
            assert!(!run(&AccountsSession, &tree).is_empty());
            let directory = tree.path("/var/lib/AccountsService/users");
            std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o000)).unwrap();
            let denied = std::fs::read(tree.path(ACCOUNTS)).is_err();
            let rows = AccountsSession.run(&context(&tree));
            std::fs::set_permissions(directory, std::fs::Permissions::from_mode(0o755)).unwrap();
            if denied {
                assert!(rows.unwrap().is_empty());
            }
        }
    }

    #[test]
    fn an_unknown_display_manager_keeps_the_legacy_accountsservice_check() {
        let tree = system(&[]);
        manager(&tree, GDM_UNIT, "/usr/sbin/gdm3");
        tree.file(ACCOUNTS, "[User]\nXSession=xfce\n");
        assert!(run(&LoginOffer, &tree).is_empty());
        finding_is(
            only(&run(&AccountsSession, &tree)),
            "SES-006",
            Severity::Info,
            &["XSession=xfce", "by default"],
            &[at(ACCOUNTS, Some(2))],
        );
    }

    #[test]
    fn legacy_accountsservice_distinguishes_inaccessible_and_invalid_paths() {
        let tree = system(&[]);
        tree.file(ACCOUNTS, "[User]\nXSession=xfce\n");
        assert!(!run(&AccountsSession, &tree).is_empty());
        let directory = tree.path("/var/lib/AccountsService/users");
        std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o000)).unwrap();
        let denied = std::fs::read(tree.path(ACCOUNTS)).is_err();
        let result = AccountsSession.run(&context(&tree));
        std::fs::set_permissions(directory, std::fs::Permissions::from_mode(0o755)).unwrap();
        if denied {
            assert!(result.unwrap().is_empty());
        }

        std::fs::remove_file(tree.path(ACCOUNTS)).unwrap();
        tree.link(ACCOUNTS, "lee");
        let err = AccountsSession.run(&context(&tree)).unwrap_err();
        assert!(err.to_string().contains(ACCOUNTS), "{err}");
    }

    const FEDORA_GDM_UNIT: &str = "/usr/lib/systemd/system/gdm.service";
    const SDDM_UNIT: &str = "/usr/lib/systemd/system/sddm.service";
    const SDDM_CONF: &str = "/etc/sddm.conf";
    const STATE: &str = "/var/lib/sddm/state.conf";
    const TAMARACK: &str = "/usr/share/wayland-sessions/tamarack.desktop";
    const FIRST_WAYLAND: &str = "/usr/share/wayland-sessions/alder-wayland.desktop";
    const FIRST_X11: &str = "/usr/share/xsessions/alder-x11.desktop";

    /// A Fedora root with the two Regolith session rpms, their launchers,
    /// and `packages` (name and version).
    fn fedora(packages: &[(&str, &str)]) -> TempTree {
        use doctor_core::testutil::{Rpm, rpm_database};
        let tree = TempTree::new();
        let rpms: Vec<Rpm> = [
            ("regolith-session-flashback", "1.3.1"),
            ("regolith-session-sway", "1.3.1"),
        ]
        .into_iter()
        .chain(packages.iter().copied())
        .map(|(name, version)| Rpm {
            version: version.into(),
            release: "1.fc44".into(),
            ..Rpm::new(name)
        })
        .collect();
        tree.file("/etc/os-release", "ID=fedora\nVERSION_ID=44\n")
            .file(doctor_core::rpmdb::PATHS[0], rpm_database(&rpms))
            .file("/etc/passwd", "lee:x:1000:1000:Lee:/home/lee:/bin/bash\n")
            .dir("/home/lee");
        for (path, launcher) in [
            (X11, "/usr/bin/regolith-session-x11-launch"),
            (WAYLAND, "/usr/bin/regolith-session-wayland-launch"),
        ] {
            desktop(&tree, path, &format!("TryExec={launcher}\n"));
            program(&tree, launcher);
        }
        tree
    }

    /// A unit linked as `display-manager.service`, and its program.
    fn linked(tree: &TempTree, unit: &str, executable: &str) {
        tree.file(unit, format!("[Service]\nExecStart={executable}\n"))
            .link(LINK, unit);
        program(tree, executable);
    }

    /// An SDDM root of either family, the X server present.
    fn sddm(rpm: bool, version: Option<&str>) -> TempTree {
        let packages: Vec<(&str, &str)> = version.map(|v| ("sddm", v)).into_iter().collect();
        let tree = if rpm {
            fedora(&packages)
        } else {
            system(&packages)
        };
        linked(&tree, SDDM_UNIT, "/usr/bin/sddm");
        if !rpm {
            tree.file(CHOSEN, "/usr/bin/sddm\n");
        }
        program(&tree, "/usr/bin/X");
        tree
    }

    fn advice(row: &Finding) -> &str {
        &row.fixes[0].summary
    }

    #[test]
    fn rpm_start_reports_none_and_names_the_unit_by_package_order() {
        let mut packages = vec![("plasma-login-manager", "6.6.2")];
        for (added, unit) in [
            (None, "plasmalogin.service"),
            (Some(("sddm", "0.21.0")), "sddm.service"),
            (Some(("lightdm", "1.32.0")), "lightdm.service"),
            (Some(("gdm", "50.3")), "gdm.service"),
        ] {
            packages.extend(added);
            let tree = fedora(&packages);
            let rows = run(&DisplayManagerStart, &tree);
            finding_is(
                only(&rows),
                "SES-015",
                Severity::Warning,
                &["does not exist"],
                &[at(LINK, None).with_note("none")],
            );
            assert!(
                advice(&rows[0]).contains(&format!("`sudo systemctl enable --force {unit}`")),
                "{rows:?}"
            );
            tree.link(LINK, "/dev/null");
            let rows = run(&DisplayManagerStart, &tree);
            finding_is(
                only(&rows),
                "SES-015",
                Severity::Warning,
                &["masked"],
                &[at(LINK, None).with_note("none"), note("/dev/null")],
            );
            assert!(advice(&rows[0]).contains(unit), "{rows:?}");
        }
        assert!(run(&DisplayManagerStart, &fedora(&[])).is_empty());
    }

    #[test]
    fn rpm_start_reports_missing_units_and_programs_but_no_mismatch() {
        let tree = fedora(&[]);
        tree.link(LINK, SDDM_UNIT);
        let rows = run(&DisplayManagerStart, &tree);
        finding_is(
            only(&rows),
            "SES-015",
            Severity::Error,
            &[SDDM_UNIT, "which is missing"],
            &[at(LINK, None).with_note("missing"), note(SDDM_UNIT)],
        );
        assert!(
            advice(&rows[0]).contains("enable --force sddm.service"),
            "expected a repair for the linked SDDM unit: {rows:?}"
        );
        tree.file(SDDM_UNIT, "[Service]\nExecStart=/usr/bin/sddm\n");
        let rows = run(&DisplayManagerStart, &tree);
        finding_is(
            only(&rows),
            "SES-015",
            Severity::Error,
            &["whose program /usr/bin/sddm is missing"],
            &[at(LINK, None).with_note("missing"), note(SDDM_UNIT)],
        );
        // A present program is quiet, whatever another file says.
        program(&tree, "/usr/bin/sddm");
        tree.file(CHOSEN, "/usr/sbin/gdm\n");
        assert!(run(&DisplayManagerStart, &tree).is_empty());
        // Another display manager is quiet, and another one installed does not
        // matter while one is linked.
        let tree = fedora(&[("plasma-login-manager", "6.6.2"), ("sddm", "0.21.0")]);
        linked(
            &tree,
            "/usr/lib/systemd/system/plasmalogin.service",
            "/usr/bin/plasmalogin",
        );
        assert!(run(&DisplayManagerStart, &tree).is_empty());
        assert!(run(&LoginOffer, &tree).is_empty());
    }

    #[test]
    fn rpm_start_requires_a_link_for_each_packaged_display_manager() {
        for (package, unit, executable) in [
            ("gdm", FEDORA_GDM_UNIT, "/usr/sbin/gdm"),
            ("lightdm", LIGHTDM_UNIT, "/usr/sbin/lightdm"),
            ("sddm", SDDM_UNIT, "/usr/bin/sddm"),
            (
                "plasma-login-manager",
                "/usr/lib/systemd/system/plasmalogin.service",
                "/usr/bin/plasmalogin",
            ),
        ] {
            let tree = fedora(&[(package, "50.3")]);
            for message in ["does not exist", "is masked"] {
                let rows = run(&DisplayManagerStart, &tree);
                let row = only(&rows);
                assert_eq!(row.severity, Severity::Warning);
                assert_eq!(row.evidence[0], at(LINK, None).with_note("none"));
                assert!(row.message.contains(message), "{row:?}");
                assert!(advice(row).contains(unit.rsplit('/').next().unwrap()));
                if message == "does not exist" {
                    tree.link(LINK, "/dev/null");
                }
            }
            std::fs::remove_file(tree.path(LINK)).unwrap();
            linked(&tree, unit, executable);
            assert!(run(&DisplayManagerStart, &tree).is_empty(), "{package}");
        }
    }

    #[test]
    fn dpkg_start_keeps_its_package_and_mismatch_rules_with_sddm() {
        let tree = system(&[("sddm", "0.21.0")]);
        let rows = run(&DisplayManagerStart, &tree);
        finding_is(
            only(&rows),
            "SES-015",
            Severity::Warning,
            &["although sddm is installed"],
            &[at(LINK, None).with_note("none")],
        );
        assert!(advice(&rows[0]).contains("dpkg-reconfigure"));
        linked(&tree, SDDM_UNIT, "/usr/bin/sddm");
        tree.file(CHOSEN, "/usr/bin/sddm\n");
        assert!(run(&DisplayManagerStart, &tree).is_empty());
        tree.file(CHOSEN, "/usr/sbin/lightdm\n");
        program(&tree, "/usr/sbin/lightdm");
        let rows = run(&DisplayManagerStart, &tree);
        finding_is(
            only(&rows),
            "SES-015",
            Severity::Warning,
            &["chooses lightdm.service"],
            &[
                at(LINK, None).with_note("mismatch"),
                note(SDDM_UNIT),
                at(CHOSEN, Some(1)),
            ],
        );
        assert!(advice(&rows[0]).contains("dpkg-reconfigure"));
    }

    #[test]
    fn fedora_gdm_offers_by_its_own_configuration() {
        let tree = fedora(&[("gdm", "50.3")]);
        linked(&tree, FEDORA_GDM_UNIT, "/usr/sbin/gdm");
        program(&tree, "/usr/bin/Xorg");
        assert!(run(&LoginOffer, &tree).is_empty());
        let config = "/etc/gdm/custom.conf";
        tree.file(config, "[daemon]\nXorgEnable=false\n");
        let rows = run(&LoginOffer, &tree);
        finding_is(
            only(&rows),
            "SES-014",
            Severity::Warning,
            &["GDM 50", "XorgEnable=false"],
            &[at(config, Some(2)).with_note("type-disabled")],
        );
        assert_eq!(rows[0].sessions, [Session::I3]);
        tree.file("/run/gdm/custom.conf", "[daemon]\nXorgEnable=1\n");
        assert!(
            run(&LoginOffer, &tree).is_empty(),
            "the runtime override restores the session"
        );
        std::fs::remove_file(tree.path("/usr/bin/Xorg")).unwrap();
        finding_is(
            only(&run(&LoginOffer, &tree)),
            "SES-014",
            Severity::Warning,
            &["Xorg is not installed"],
            &[at("/usr/bin/Xorg", None).with_note("type-disabled")],
        );
        // Without a remembered session Fedora's GDM falls back to gnome; there
        // is no ubuntu step.
        let first = "/usr/share/xsessions/Quartz.desktop";
        desktop(&tree, first, "");
        desktop(&tree, "/usr/share/xsessions/amber-seat.desktop", "");
        desktop(&tree, UBUNTU, "");
        desktop(&tree, GNOME, "");
        finding_is(
            only(&run(&AccountsSession, &tree)),
            "SES-006",
            Severity::Info,
            &["GDM starts gnome", "gnome, then the first session name"],
            &[at(GNOME, None).with_note("fallback")],
        );
        std::fs::remove_file(tree.path(GNOME)).unwrap();
        program(&tree, "/usr/bin/Xorg");
        finding_is(
            only(&run(&AccountsSession, &tree)),
            "SES-006",
            Severity::Info,
            &["GDM starts Quartz"],
            &[at(first, None).with_note("fallback")],
        );
        // An rpm system that is not Fedora keeps the AccountsService rule.
        tree.file("/etc/os-release", "ID=rocky\nID_LIKE=\"rhel fedora\"\n")
            .file(config, "[daemon]\nXorgEnable=false\n")
            .file(ACCOUNTS, "[User]\nXSession=gnome\n");
        assert!(run(&LoginOffer, &tree).is_empty());
        finding_is(
            only(&run(&AccountsSession, &tree)),
            "SES-006",
            Severity::Info,
            &["XSession=gnome", "by default"],
            &[at(ACCOUNTS, Some(2))],
        );
    }

    #[test]
    fn gdm_menu_order_depends_on_the_generation() {
        let local = "/usr/local/share/xsessions/regolith-x11.desktop";
        for (version, hidden) in [
            ("46.2-1ubuntu1", false),
            ("48.0-1", false),
            ("49.2-1", true),
            ("50.0-1ubuntu1", true),
        ] {
            let tree = gdm(version);
            desktop(&tree, local, "NoDisplay=1\n");
            let rows = run(&LoginOffer, &tree);
            if hidden {
                finding_is(
                    only(&rows),
                    "SES-014",
                    Severity::Warning,
                    &[local, "first", "NoDisplay=1"],
                    &[at(local, Some(3)).with_note("hidden")],
                );
            } else {
                assert!(rows.is_empty(), "{version}: {rows:?}");
            }
        }
        // 49 and later read the system directories before the data
        // directories, for both types.
        let tree = gdm("50.0-1ubuntu1");
        let builtin = "/usr/share/gdm/BuiltInSessions/regolith-wayland.desktop";
        desktop(&tree, builtin, "Hidden=TRUE\n");
        assert!(run(&LoginOffer, &tree).is_empty());
        desktop(&tree, builtin, "NoDisplay=True\n");
        assert!(run(&LoginOffer, &tree).is_empty());
        desktop(&tree, builtin, "Hidden=true\n");
        finding_is(
            only(&run(&LoginOffer, &tree)),
            "SES-014",
            Severity::Warning,
            &[builtin, "Hidden=true"],
            &[at(builtin, Some(3)).with_note("hidden")],
        );
        // Before 46 the daemon's lookup stands, and it ignores NoDisplay.
        let tree = gdm("45.1-1");
        desktop(
            &tree,
            "/usr/local/share/wayland-sessions/regolith-wayland.desktop",
            "NoDisplay=true\n",
        );
        assert!(run(&LoginOffer, &tree).is_empty());
    }

    #[test]
    fn gdm_before_the_session_menu_uses_the_daemon_lookup() {
        let tree = gdm("43.8-2");
        let local = "/usr/local/share/wayland-sessions/regolith-wayland.desktop";
        desktop(&tree, local, "Hidden=true\n");
        finding_is(
            only(&run(&LoginOffer, &tree)),
            "SES-014",
            Severity::Warning,
            &[local, "sets Hidden=true"],
            &[at(local, Some(3)).with_note("hidden")],
        );
        desktop(&tree, local, "TryExec=/opt/legacy/bin/login-launch\n");
        finding_is(
            only(&run(&LoginOffer, &tree)),
            "SES-014",
            Severity::Warning,
            &["TryExec=/opt/legacy/bin/login-launch", "GDM's PATH"],
            &[at(local, Some(3)).with_note("tryexec")],
        );
        std::fs::remove_file(tree.path(local)).unwrap();
        std::fs::remove_file(tree.path(WAYLAND)).unwrap();
        assert!(run(&LoginOffer, &tree).is_empty());

        let config = "/etc/gdm3/daemon.conf";
        tree.file(config, "[daemon]\nWaylandEnable=false\n");
        finding_is(
            only(&run(&LoginOffer, &tree)),
            "SES-014",
            Severity::Warning,
            &["WaylandEnable=false"],
            &[at(config, Some(2)).with_note("type-disabled")],
        );
    }

    #[test]
    fn a_menu_hidden_session_keeps_the_daemon_choice() {
        let tree = gdm("50.0-1ubuntu1");
        let shadow = "/usr/share/gdm/greeter/wayland-sessions/regolith-wayland.desktop";
        desktop(&tree, shadow, "NoDisplay=true\n");
        desktop(&tree, GNOME, "");
        tree.file(ACCOUNTS, "[User]\nSession=regolith-wayland\n");
        assert_eq!(only(&run(&LoginOffer, &tree)).sessions, [Session::Sway]);
        assert!(run(&AccountsSession, &tree).is_empty());
    }

    #[test]
    fn fedora_gdm_menu_and_runtime_keys_report_their_own_evidence() {
        let early = "/etc/X11/sessions/regolith-x11.desktop";
        let runtime = "/run/gdm/custom.conf";
        for (version, reports) in [("48.0", false), ("49.1", true)] {
            let tree = fedora(&[("gdm", version)]);
            linked(&tree, FEDORA_GDM_UNIT, "/usr/sbin/gdm");
            program(&tree, "/usr/bin/Xorg");
            program(&tree, "/usr/bin/Xwayland");
            desktop(&tree, early, "NoDisplay=1\n");
            let rows = run(&LoginOffer, &tree);
            if reports {
                finding_is(
                    only(&rows),
                    "SES-014",
                    Severity::Warning,
                    &[early, "NoDisplay=1"],
                    &[at(early, Some(3)).with_note("hidden")],
                );
                tree.file(early, "[Desktop Entry]\nNoDisplay=true\n");
                assert!(run(&LoginOffer, &tree).is_empty());
                tree.file(early, "[Desktop Entry]\nName=Session\ninvalid key file\n");
                assert!(run(&LoginOffer, &tree).is_empty());
            } else {
                assert!(rows.is_empty(), "{rows:?}");
            }
        }

        let tree = fedora(&[("gdm", "50.3")]);
        linked(&tree, FEDORA_GDM_UNIT, "/usr/sbin/gdm");
        program(&tree, "/usr/bin/Xorg");
        tree.file(
            runtime,
            "[daemon]\nWaylandEnable=false\nPreferredDisplayServer=xorg\n",
        );
        let rows = run(&LoginOffer, &tree);
        assert_eq!(rows.len(), 2, "{rows:?}");
        for (row, (key, line)) in rows
            .iter()
            .zip([("WaylandEnable", 2), ("PreferredDisplayServer", 3)])
        {
            finding_is(
                row,
                "SES-014",
                Severity::Info,
                &[key, "has no effect"],
                &[at(runtime, Some(line)).with_note("no-effect")],
            );
        }
    }

    #[test]
    fn sddm_type_gates_follow_the_display_server() {
        let tree = sddm(false, Some("0.21.0"));
        assert!(run(&LoginOffer, &tree).is_empty());
        std::fs::remove_file(tree.path("/usr/bin/X")).unwrap();
        let rows = run(&LoginOffer, &tree);
        assert_eq!(rows.len(), 2, "both session types depend on the X server");
        for row in &rows {
            assert_eq!(
                row.evidence,
                [at("/usr/bin/X", None).with_note("type-disabled")]
            );
        }
        let tree = sddm(true, Some("0.21.0"));
        std::fs::remove_file(tree.path("/usr/bin/X")).unwrap();
        let rows = run(&LoginOffer, &tree);
        assert_eq!(
            only(&rows).sessions,
            [Session::I3],
            "the Fedora default still offers Wayland"
        );
        tree.file(
            SDDM_CONF,
            "[XDisplay]\nServerPath = /opt/display/bin/X-seat # alternate\n",
        );
        program(&tree, "/opt/display/bin/X-seat");
        assert!(run(&LoginOffer, &tree).is_empty());
        tree.file(
            SDDM_CONF,
            "DisplayServer=X11-User\n[X11]\nServerPath=/opt/display/bin/unavailable\n",
        );
        let rows = run(&LoginOffer, &tree);
        assert_eq!(rows.len(), 2);
        for row in &rows {
            assert_eq!(
                row.evidence,
                [at(SDDM_CONF, Some(3)).with_note("type-disabled")]
            );
        }
    }

    #[test]
    fn sddm_directories_and_visibility() {
        let tree = sddm(false, Some("0.21.0"));
        let drop_in = "/etc/sddm.conf.d/17-desktop-path.conf";
        tree.file(
            drop_in,
            "[WaylandDisplay]\nSessionDir=/usr/local/share/wayland-sessions\n",
        );
        let rows = run(&LoginOffer, &tree);
        finding_is(
            only(&rows),
            "SES-014",
            Severity::Warning,
            &["SessionDir=/usr/local/share/wayland-sessions"],
            &[at(drop_in, Some(2)).with_note("not-in-directories")],
        );
        tree.file(
            SDDM_CONF,
            "[Wayland]\nSessionDir=/usr/share/wayland-sessions\n",
        );
        assert!(
            run(&LoginOffer, &tree).is_empty(),
            "the main config restores the default directory"
        );
        desktop(&tree, X11, "Hidden=TRUE\n");
        finding_is(
            only(&run(&LoginOffer, &tree)),
            "SES-014",
            Severity::Warning,
            &["Hidden=TRUE", "leaves it out"],
            &[at(X11, Some(3)).with_note("hidden")],
        );
        desktop(&tree, X11, "Hidden=1\nNoDisplay=1\n");
        assert!(
            run(&LoginOffer, &tree).is_empty(),
            "numeric booleans leave the session visible"
        );
        desktop(&tree, X11, "Hidden=true\n");
        tree.file(
            SDDM_CONF,
            "[Wayland]\nSessionDir=/usr/share/wayland-sessions\n[X11]\nSessionDir=\n",
        );
        finding_is(
            only(&run(&LoginOffer, &tree)),
            "SES-014",
            Severity::Warning,
            &["holds no regolith-x11.desktop"],
            &[at(SDDM_CONF, Some(4)).with_note("not-in-directories")],
        );
    }

    #[test]
    fn sddm_tryexec_uses_the_greeter_path() {
        let tree = sddm(true, Some("0.21.0"));
        let local = "/usr/local/share/wayland-sessions/regolith-wayland.desktop";
        desktop(&tree, local, "TryExec=seat-available\n");
        program(&tree, "/opt/login-tools/bin/seat-available");
        let rows = run(&LoginOffer, &tree);
        finding_is(
            only(&rows),
            "SES-014",
            Severity::Warning,
            &["TryExec=seat-available", "SDDM's greeter PATH"],
            &[at(local, Some(3)).with_note("tryexec")],
        );
        tree.file(SDDM_CONF, "[Users]\nDefaultPath=/opt/login-tools/bin\n");
        assert!(run(&LoginOffer, &tree).is_empty());
        tree.file("/etc/environment", "PATH=/usr/bin\n");
        assert_eq!(
            run(&LoginOffer, &tree).len(),
            1,
            "the environment PATH takes precedence"
        );
        // SES-001 reports a missing launcher on the session file itself.
        std::fs::remove_file(tree.path(local)).unwrap();
        desktop(&tree, X11, "TryExec=/usr/bin/unavailable-session\n");
        assert!(run(&LoginOffer, &tree).is_empty());
    }

    #[test]
    fn sddm_greeter_path_defaults_and_the_first_session_copy() {
        let early = "/usr/local/share/wayland-sessions/regolith-wayland.desktop";
        for rpm in [false, true] {
            let tree = sddm(rpm, Some("0.21.0"));
            desktop(&tree, early, "TryExec=show-session\n");
            program(&tree, "/usr/local/bin/show-session");
            let rows = run(&LoginOffer, &tree);
            if rpm {
                assert!(rows.is_empty(), "{rows:?}");
            } else {
                finding_is(
                    only(&rows),
                    "SES-014",
                    Severity::Warning,
                    &[early, "TryExec=show-session"],
                    &[at(early, Some(3)).with_note("tryexec")],
                );
            }
            tree.file("/etc/environment", "PATH=/usr/local/bin:/usr/bin\n");
            assert!(run(&LoginOffer, &tree).is_empty());
            desktop(&tree, early, "TryExec=/opt/seat/show-session\n");
            finding_is(
                only(&run(&LoginOffer, &tree)),
                "SES-014",
                Severity::Warning,
                &[early, "TryExec=/opt/seat/show-session"],
                &[at(early, Some(3)).with_note("tryexec")],
            );
            program(&tree, "/opt/seat/show-session");
            assert!(run(&LoginOffer, &tree).is_empty());
        }
    }

    #[test]
    fn sddm_list_order_depends_on_the_build() {
        for (rpm, version, first) in [
            (false, Some("0.20.0-3"), FIRST_X11),
            (false, Some("0.21.0"), FIRST_WAYLAND),
            (false, None, FIRST_WAYLAND),
            (true, Some("0.21.0"), FIRST_WAYLAND),
        ] {
            let tree = sddm(rpm, version);
            desktop(&tree, FIRST_X11, "");
            desktop(&tree, FIRST_WAYLAND, "");
            finding_is(
                only(&run(&AccountsSession, &tree)),
                "SES-006",
                Severity::Info,
                &["SDDM preselects", "first session of its list"],
                &[at(first, None).with_note("fallback")],
            );
        }
    }

    #[test]
    fn sddm_preselects_the_last_session_path() {
        let tree = sddm(false, Some("0.21.0"));
        desktop(&tree, TAMARACK, "");
        desktop(&tree, FIRST_WAYLAND, "");
        tree.file(STATE, format!("[Last]\nSession={TAMARACK}\n"));
        finding_is(
            only(&run(&AccountsSession, &tree)),
            "SES-006",
            Severity::Info,
            &["SDDM preselects tamarack", "last login"],
            &[at(STATE, Some(2)).with_note("remembered")],
        );
        for value in [
            "tamarack",
            "/usr/local/share/wayland-sessions/tamarack.desktop",
        ] {
            tree.file(STATE, format!("[Last]\nSession={value}\n"));
            finding_is(
                only(&run(&AccountsSession, &tree)),
                "SES-006",
                Severity::Info,
                &["SDDM preselects alder-wayland"],
                &[
                    at(STATE, Some(2)).with_note("fallback"),
                    at(FIRST_WAYLAND, None),
                ],
            );
        }
        // The state file sits in the sddm user's home.
        let state = "/var/lib/seat-greeter/state.conf";
        tree.file(
            "/etc/passwd",
            "lee:x:1000:1000:Lee:/home/lee:/bin/sh\nsddm:x:972:972::/var/lib/seat-greeter:/bin/false\n",
        )
        .file(state, format!("[Last]\nSession={WAYLAND}\n"));
        assert!(run(&AccountsSession, &tree).is_empty());
        // Every session left out: nothing to preselect.
        let tree = sddm(true, Some("0.21.0"));
        desktop(&tree, X11, "Hidden=true\n");
        desktop(&tree, WAYLAND, "NoDisplay=TRUE\n");
        assert!(run(&AccountsSession, &tree).is_empty());
        assert_eq!(run(&LoginOffer, &tree).len(), 2);
    }

    #[test]
    fn sddm_autologin_applies_to_the_checked_user() {
        let tree = sddm(true, Some("0.21.0"));
        desktop(
            &tree,
            TAMARACK,
            "Exec=tamarack\nHidden=true\nTryExec=/usr/bin/unavailable-session\n",
        );
        for value in ["tamarack", "tamarack.desktop", TAMARACK] {
            tree.file(
                SDDM_CONF,
                format!("[Autologin]\nUser=lee\nSession={value}\n"),
            );
            finding_is(
                only(&run(&AccountsSession, &tree)),
                "SES-006",
                Severity::Info,
                &["logs lee in automatically to tamarack"],
                &[at(SDDM_CONF, Some(3)).with_note("default")],
            );
        }
        tree.file(SDDM_CONF, "[Autologin]\nUser=someone\nSession=tamarack\n");
        assert!(
            run(&AccountsSession, &tree).is_empty(),
            "regolith-wayland is listed first"
        );
        // An empty Session takes [Last] Session; a session without Exec is no
        // autologin.
        tree.file(SDDM_CONF, "[Autologin]\nUser=lee\nSession=\n")
            .file(STATE, format!("[Last]\nSession={TAMARACK}\n"));
        finding_is(
            only(&run(&AccountsSession, &tree)),
            "SES-006",
            Severity::Info,
            &["automatically to tamarack"],
            &[at(STATE, Some(2)).with_note("default")],
        );
        // Without Exec there is no autologin, and the listed [Last] Session is
        // preselected.
        tree.file(TAMARACK, "[Desktop Entry]\nName=Tamarack\n");
        finding_is(
            only(&run(&AccountsSession, &tree)),
            "SES-006",
            Severity::Info,
            &["SDDM preselects tamarack"],
            &[at(STATE, Some(2)).with_note("remembered")],
        );
    }

    #[test]
    fn sddm_uses_the_first_session_when_autologin_names_only_a_user() {
        let tree = sddm(true, Some("0.21.0"));
        desktop(&tree, FIRST_WAYLAND, "Exec=alder\n");
        tree.file(SDDM_CONF, "[Autologin]\nUser=lee\n");
        finding_is(
            only(&run(&AccountsSession, &tree)),
            "SES-006",
            Severity::Info,
            &["preselects alder-wayland"],
            &[at(FIRST_WAYLAND, None).with_note("fallback")],
        );
        std::fs::remove_file(tree.path("/etc/passwd")).unwrap();
        assert!(run(&AccountsSession, &tree).is_empty());
    }

    #[test]
    fn rpm_lightdm_uses_fedoras_default_and_slick_greeter() {
        let default = "/usr/share/xsessions/default.desktop";
        let listed = "/usr/share/xsessions/cinnamon.desktop";
        let slick_conf = "/usr/share/lightdm/lightdm.conf.d/90-slick-greeter.conf";
        let tree = fedora(&[
            ("lightdm", "1.32.0"),
            ("slick-greeter", "2.2.7"),
            ("regolith-lightdm-config", "1.0"),
        ]);
        linked(&tree, LIGHTDM_UNIT, "/usr/sbin/lightdm");
        tree.file(slick_conf, "[Seat:*]\ngreeter-session=slick-greeter\n");
        desktop(&tree, listed, "");
        finding_is(
            only(&run(&AccountsSession, &tree)),
            "SES-006",
            Severity::Info,
            &["slick-greeter preselects cinnamon", "built-in list"],
            &[at(listed, None).with_note("fallback")],
        );
        desktop(&tree, default, "");
        finding_is(
            only(&run(&AccountsSession, &tree)),
            "SES-006",
            Severity::Info,
            &["preselects default"],
            &[at(default, None).with_note("default")],
        );
        tree.file(
            "/etc/lightdm/lightdm.conf.d/65-regolith-session.conf",
            "[Seat:*]\nuser-session=regolith-x11\ngreeter-session=slick-greeter\n",
        );
        assert!(run(&AccountsSession, &tree).is_empty());
        // lightdm-gtk: the daemon's lookup.
        let tree = fedora(&[("lightdm", "1.32.0"), ("lightdm-gtk", "2.0.9")]);
        linked(&tree, LIGHTDM_UNIT, "/usr/sbin/lightdm");
        desktop(&tree, TAMARACK, "");
        assert!(
            run(&AccountsSession, &tree).is_empty(),
            "the daemon has no configured default to start"
        );
        desktop(&tree, default, "");
        finding_is(
            only(&run(&AccountsSession, &tree)),
            "SES-006",
            Severity::Info,
            &["LightDM starts default", "built-in default"],
            &[at(default, None).with_note("default")],
        );
        let shared = "/usr/share/lightdm/sessions/default.desktop";
        desktop(&tree, shared, "");
        finding_is(
            only(&run(&AccountsSession, &tree)),
            "SES-006",
            Severity::Info,
            &["LightDM starts default"],
            &[at(shared, None).with_note("default")],
        );
    }

    #[test]
    fn sddm_autologin_uses_only_configuration_and_can_start_with_an_empty_list() {
        let tree = sddm(true, Some("0.21.0"));
        desktop(
            &tree,
            X11,
            "Hidden=true\nExec=regolith-session-x11-launch\n",
        );
        desktop(
            &tree,
            WAYLAND,
            "NoDisplay=true\nExec=regolith-session-wayland-launch\n",
        );
        let river = "/usr/share/wayland-sessions/river-seat.desktop";
        desktop(&tree, river, "Hidden=true\nExec=river\n");
        tree.file(STATE, "[Autologin]\nUser=lee\nSession=river-seat\n");
        assert!(run(&AccountsSession, &tree).is_empty());
        assert_eq!(run(&LoginOffer, &tree).len(), 2);

        let vendor = "/usr/lib/sddm/sddm.conf.d/20-login.conf";
        tree.file(vendor, "[Autologin]\nUser=lee\nSession=river-seat\n");
        finding_is(
            only(&run(&AccountsSession, &tree)),
            "SES-006",
            Severity::Info,
            &["automatically to river-seat"],
            &[at(vendor, Some(3)).with_note("default")],
        );
        tree.file(SDDM_CONF, "[Autologin]\nSession=regolith-wayland\n");
        assert!(run(&AccountsSession, &tree).is_empty());
        tree.file(SDDM_CONF, "[Autologin]\nUser=\n");
        assert!(run(&AccountsSession, &tree).is_empty());

        desktop(&tree, river, "Exec=river\n");
        tree.file(
            SDDM_CONF,
            format!("[Autologin]\nUser=\n[Last]\nSession={WAYLAND}\n"),
        );
        finding_is(
            only(&run(&AccountsSession, &tree)),
            "SES-006",
            Severity::Info,
            &["preselects river-seat", "remembers no last session"],
            &[at(river, None).with_note("fallback")],
        );
    }
}
