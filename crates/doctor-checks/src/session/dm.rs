//! The display manager's checks, on [`doctor_core::session::dm`]'s model:
//! SES-014 (the login screen does not offer a Regolith session), SES-015
//! (the display manager that starts is not the chosen one, or none starts)
//! and SES-006 (the display manager starts another session by default).
//!
//! Each finding's first evidence note is its kind word. The model is read
//! on dpkg systems only; on rpm systems, and when the display manager that
//! starts cannot be told, SES-006 keeps its AccountsService rule
//! ([`ses::accounts`]) and the other two report nothing.

use doctor_core::installed::PackageSystem;
use doctor_core::session::SessionType;
use doctor_core::session::dm::{
    self, Accounts, CHOSEN, Disabled, Gdm, Kind, LINK, LightDm, PACKAGES, Remembered, SessionFile,
    SessionKind, SlickChoice, Starter,
};
use doctor_core::{CheckError, Evidence, Finding, Session, Severity};

use super::ses::{self, dm_path, missing_launchers};
use super::{AccountsSession, DisplayManagerStart, LoginOffer, World, at, finding, the_sessions};

/// The display manager as far as the doctor can tell.
enum Determined {
    /// GDM, as its installed build configures it.
    Gdm(Gdm),
    /// LightDM, with its layered configuration.
    LightDm(LightDm),
    /// Another display manager.
    Other,
    /// Nothing starts, or the doctor cannot tell what does.
    Unknown,
}

fn determine(world: &World) -> Result<Determined, CheckError> {
    let inputs = &world.inputs;
    if inputs.system != PackageSystem::Dpkg {
        return Ok(Determined::Unknown);
    }
    Ok(match Starter::read(&inputs.fs)?.kind() {
        Some(Kind::Gdm) => match Gdm::read(&inputs.fs, &inputs.installed)? {
            Some(gdm) => Determined::Gdm(gdm),
            None => Determined::Unknown,
        },
        Some(Kind::LightDm) => Determined::LightDm(LightDm::read(&inputs.fs)?),
        Some(Kind::Other) => Determined::Other,
        None => Determined::Unknown,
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
    if inputs.system != PackageSystem::Dpkg {
        return Ok(Vec::new());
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
        Determined::Other | Determined::Unknown => Ok(Vec::new()),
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
        let found = Gdm::find(fs, &dirs, spec.name)?;
        if let Some(file) = &found {
            if Gdm::is_session(fs, file)? {
                continue;
            }
        }
        let kind = gdm_kind(spec.kind);
        let type_name = match kind {
            SessionKind::Wayland => "Wayland",
            SessionKind::X11 => "X11",
        };
        if let Some(reason) = types.disabled.get(&kind) {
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
            out.push(not_offered(
                spec.session,
                spec.name,
                why,
                vec![evidence.with_note("type-disabled")],
            ));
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
        Determined::Other => Ok(Vec::new()),
        Determined::Unknown => ses::accounts(world),
    }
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
            if dm::is_regolith(&r.name) {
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
    if dm::is_regolith(&name) {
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
    if let Some(version) =
        slick_version.filter(|_| is_slick_greeter(world, greeter.as_deref()).unwrap_or(false))
    {
        return Ok(match dm::slick_greeter_choice(fs, &version, &name)? {
            SlickChoice::Given(chosen) => {
                if dm::is_regolith(&chosen) {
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
                if dm::is_regolith(&chosen) {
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
    if dm::is_regolith(&name) {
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
