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
    if let Some(version) =
        slick_version.filter(|_| is_slick_greeter(world, greeter.as_deref()).unwrap_or(false))
    {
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
    fn sddm_with_a_matching_unit_leaves_all_three_checks_quiet() {
        let tree = system(&[("sddm", "0.21.0")]);
        manager(
            &tree,
            "/usr/lib/systemd/system/sddm.service",
            "/usr/bin/sddm",
        );
        tree.file(ACCOUNTS, "[User]\nXSession=plasma\n");
        assert!(run(&DisplayManagerStart, &tree).is_empty());
        assert!(run(&LoginOffer, &tree).is_empty());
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
        assert!(run(&LoginOffer, &tree).is_empty());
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
}
