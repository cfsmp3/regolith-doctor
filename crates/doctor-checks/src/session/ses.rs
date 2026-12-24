//! SES: the session itself (its files and programs, NVIDIA on sway, the
//! polkit agent, AccountsService, linked state, crash reports, oomd).

use std::collections::BTreeMap;
use std::io::ErrorKind;

use doctor_core::installed::{self, PackageSystem};
use doctor_core::session::desktop::{KeyFile, exec_program, unescape};
use doctor_core::session::programs::{self, Resolution};
use doctor_core::session::{SessionType, Spec, abrt, apport, coredump, join, pam};
use doctor_core::utc::Utc;
use doctor_core::{CheckError, Evidence, FileKind, Finding, FsError, RootFs, Session, Severity};

use super::{
    AccountsSession, CrashReports, Grouped, LinkedState, NvidiaSway, Oomd, PolkitAgent,
    SessionFiles, World, at, finding, the_sessions,
};
use crate::packager::Packager;

/// Where systemd looks for user units, in priority order.
const USER_UNIT_DIRS: [&str; 3] = [
    "/etc/systemd/user",
    "/usr/local/lib/systemd/user",
    "/usr/lib/systemd/user",
];

/// Where systemd looks for a bare `ExecStart=` program.
const SYSTEMD_EXEC_PATH: [&str; 4] = ["/usr/local/sbin", "/usr/local/bin", "/usr/sbin", "/usr/bin"];

/// The `PATH` GDM uses when `/etc/environment` sets none.
const DM_DEFAULT_PATH: &str = "/usr/local/bin:/usr/bin:/bin";

/// The display manager's `PATH`: the one `/etc/environment` sets.
pub(super) fn dm_path(world: &World) -> Result<Vec<String>, CheckError> {
    let text = world
        .inputs
        .fs
        .read_to_string("/etc/environment")?
        .unwrap_or_default();
    let value = pam::parse_environment(&text)
        .into_iter()
        .rev()
        .find(|s| s.name == "PATH")
        .and_then(|s| s.value)
        .unwrap_or_else(|| DM_DEFAULT_PATH.to_owned());
    Ok(value
        .split(':')
        .filter(|e| e.starts_with('/'))
        .map(str::to_owned)
        .collect())
}

/// The first user unit file of that name, as a path inside the root.
fn user_unit(world: &World, name: &str) -> Result<Option<String>, CheckError> {
    for dir in USER_UNIT_DIRS {
        let path = join(dir, name);
        if world.inputs.fs.kind(&path)? == FileKind::File {
            return Ok(Some(path));
        }
    }
    Ok(None)
}

/// A unit's `ExecStart=` program and line.
fn exec_start(world: &World, unit: &str) -> Result<Option<(String, u32)>, CheckError> {
    let text = world.inputs.fs.read_to_string(unit)?.unwrap_or_default();
    Ok(text.lines().enumerate().find_map(|(i, line)| {
        let value = line.trim().strip_prefix("ExecStart=")?;
        let value = value.trim_start_matches(['-', '@', ':', '+', '!']);
        let program = value.split_whitespace().next()?;
        Some((program.to_owned(), i as u32 + 1))
    }))
}

/// The launchers SES-001 reports missing for a session: the programs its
/// session file's `Exec` and `TryExec` name that are not found on the
/// display manager's `PATH`.
pub(super) fn missing_launchers(world: &World, spec: &Spec) -> Result<Vec<String>, CheckError> {
    let fs = &world.inputs.fs;
    let Some(bytes) = fs.read(spec.session_file)? else {
        return Ok(Vec::new());
    };
    let dm_path = dm_path(world)?;
    let keys = KeyFile::parse(&bytes);
    let mut out = Vec::new();
    for key in ["Exec", "TryExec"] {
        let Some(entry) = keys.get(key) else {
            continue;
        };
        let value = unescape(&entry.value);
        let name = if key == "Exec" {
            exec_program(&value)
        } else {
            Some(value.trim().to_owned())
        };
        let Some(name) = name.filter(|n| !n.is_empty()) else {
            continue;
        };
        if programs::resolve(fs, &name, Some(&dm_path))? == Resolution::Missing {
            out.push(name);
        }
    }
    Ok(out)
}

/// One thing a session needs that is missing.
struct Missing {
    message: String,
    evidence: Evidence,
    /// The path whose owner is the package to install.
    lookup: Lookup,
}

enum Lookup {
    Path(String),
    Program(String),
}

/// SES-001.
pub(super) fn files(world: &World) -> Result<Vec<Finding>, CheckError> {
    let fs = &world.inputs.fs;
    let dm_path = dm_path(world)?;
    let mut grouped: Grouped<String, (Missing, &'static str)> = Grouped::new();
    for model in &world.models {
        let spec = model.spec;
        let mut missing: Vec<(String, Missing)> = Vec::new();
        let file = |path: &str, what: &str| {
            (
                path.to_owned(),
                Missing {
                    message: format!("{what} {path} is missing"),
                    evidence: Evidence::file(path),
                    lookup: Lookup::Path(path.to_owned()),
                },
            )
        };
        let program = |name: &str, what: &str, evidence: Evidence| {
            (
                format!("program {name}"),
                Missing {
                    message: format!("{what} `{name}` cannot be found"),
                    evidence,
                    lookup: if name.contains('/') {
                        Lookup::Path(name.to_owned())
                    } else {
                        Lookup::Program(name.to_owned())
                    },
                },
            )
        };
        match fs.read(spec.session_file)? {
            None => missing.push(file(spec.session_file, "The session file")),
            Some(bytes) => {
                let keys = KeyFile::parse(&bytes);
                for key in ["Exec", "TryExec"] {
                    let Some(entry) = keys.get(key) else {
                        continue;
                    };
                    let value = unescape(&entry.value);
                    let name = if key == "Exec" {
                        exec_program(&value)
                    } else {
                        Some(value.trim().to_owned())
                    };
                    let Some(name) = name.filter(|n| !n.is_empty()) else {
                        continue;
                    };
                    if programs::resolve(fs, &name, Some(&dm_path))? == Resolution::Missing {
                        missing.push(program(
                            &name,
                            &format!("The launcher the session file's {key} names,"),
                            at(spec.session_file, Some(entry.line)),
                        ));
                    }
                }
            }
        }
        if programs::resolve(fs, "gnome-session", Some(&dm_path))? == Resolution::Missing {
            missing.push(program(
                "gnome-session",
                "The session manager",
                Evidence::file(spec.launcher),
            ));
        }
        if let Some(units) = spec.user_units {
            match user_unit(world, units.unit)? {
                None => missing.push(file(&join(USER_UNIT_DIRS[2], units.unit), "The user unit")),
                Some(unit) => {
                    if let Some((name, line)) = exec_start(world, &unit)? {
                        let search: Vec<String> =
                            SYSTEMD_EXEC_PATH.iter().map(|d| (*d).to_owned()).collect();
                        if programs::resolve(fs, &name, Some(&search))? == Resolution::Missing {
                            missing.push(program(
                                &name,
                                "The session script the user unit runs,",
                                at(&unit, Some(line)),
                            ));
                        }
                    }
                }
            }
            if user_unit(world, units.target)?.is_none() {
                missing.push(file(
                    &join(USER_UNIT_DIRS[2], units.target),
                    "The user unit",
                ));
            }
        } else if programs::resolve(fs, spec.session_script, Some(&dm_path))? == Resolution::Missing
        {
            missing.push(file(spec.session_script, "The window-manager script"));
        }
        if programs::resolve(fs, spec.wm, model.wm_path().as_deref())? == Resolution::Missing {
            missing.push(program(
                spec.wm,
                "The window manager",
                Evidence::file(spec.session_script),
            ));
        }
        if fs.kind(spec.gnome_session_file)? != FileKind::File {
            missing.push(file(
                spec.gnome_session_file,
                "gnome-session's session file",
            ));
        }
        if fs.kind(spec.wm_config)? != FileKind::File {
            missing.push(file(spec.wm_config, "The window manager configuration"));
        }
        for (key, item) in missing {
            grouped.add(key, spec.session, (item, spec.package));
        }
    }
    let mut out = Vec::new();
    for (_, sessions, (item, session_package)) in grouped.into_iter() {
        let owner = match &item.lookup {
            Lookup::Path(path) => world.inputs.owner(path)?,
            Lookup::Program(name) => world.inputs.program_owner(name)?,
        };
        let packager = Packager(world.inputs.system);
        let fix = match owner {
            Some(package) => format!(
                "Reinstall {package}, which ships it: `{}`.",
                packager.reinstall(&package)
            ),
            None => format!(
                "Install {session_package}: `{}`.",
                packager.install(&[session_package])
            ),
        };
        out.push(finding(
            SessionFiles::ID,
            Severity::Error,
            &sessions,
            format!(
                "{}, so {} cannot start",
                item.message,
                the_sessions(&sessions)
            ),
            vec![item.evidence],
            SessionFiles::FIX_CLASS,
            fix,
        ));
    }
    Ok(out)
}

/// The resource that makes the sway session start with `--unsupported-gpu`.
const UNSUPPORTED_GPU: &str = "regolith.sway.unsupported_gpu";

/// Whether the proprietary NVIDIA driver is loaded, with the evidence:
/// `/sys/module/nvidia` when it is a directory, otherwise the first line
/// of `/proc/modules` that starts with `nvidia `. SES-003's rule; COMP-001
/// shares it.
pub(super) fn nvidia_loaded(fs: &RootFs) -> Result<Option<Evidence>, CheckError> {
    if fs.kind("/sys/module/nvidia")? == FileKind::Dir {
        return Ok(Some(Evidence::file("/sys/module/nvidia")));
    }
    let modules = fs.read_to_string("/proc/modules")?.unwrap_or_default();
    Ok(modules
        .lines()
        .position(|l| l.starts_with("nvidia "))
        .map(|i| at("/proc/modules", Some(i as u32 + 1))))
}

/// SES-003.
pub(super) fn nvidia(world: &World) -> Result<Vec<Finding>, CheckError> {
    let fs = &world.inputs.fs;
    if !world.models.iter().any(|m| m.spec.session == Session::Sway) {
        return Ok(Vec::new());
    }
    let Some(xresources) = world.inputs.in_home(".config/regolith3/Xresources") else {
        return Ok(Vec::new());
    };
    let Some(evidence) = nvidia_loaded(fs)? else {
        return Ok(Vec::new());
    };
    let text = fs.read_to_string(&xresources)?.unwrap_or_default();
    let set = text.lines().any(|line| {
        line.split_once(':').is_some_and(|(name, value)| {
            name.trim() == UNSUPPORTED_GPU && value.trim().eq_ignore_ascii_case("true")
        })
    });
    if set {
        return Ok(Vec::new());
    }
    Ok(vec![finding(
        NvidiaSway::ID,
        Severity::Warning,
        &[Session::Sway],
        "The proprietary NVIDIA driver is loaded, and sway refuses to start on it without --unsupported-gpu".to_owned(),
        vec![evidence],
        NvidiaSway::FIX_CLASS,
        format!("Add the line `{UNSUPPORTED_GPU}: true` to {xresources}."),
    )])
}

/// Programs known to be polkit authentication agents.
pub(super) const POLKIT_AGENTS: [&str; 8] = [
    "mate-polkit",
    "polkit-mate-authentication-agent-1",
    "polkit-gnome-authentication-agent-1",
    "gnome-flashback-polkit",
    "polkit-kde-authentication-agent-1",
    "lxpolkit",
    "lxqt-policykit-agent",
    "xfce-polkit",
];

/// The X11 session's polkit agent unit.
const FLASHBACK_POLKIT: &str = "gnome-flashback-polkit.service";

/// SES-004.
pub(super) fn polkit(world: &World) -> Result<Vec<Finding>, CheckError> {
    let fs = &world.inputs.fs;
    let mut out = Vec::new();
    let autostart = world.autostart()?;
    for model in &world.models {
        let session = model.spec.session;
        match model.spec.kind {
            SessionType::X11 => {
                let (evidence, ok) = match user_unit(world, FLASHBACK_POLKIT)? {
                    None => (
                        Evidence::file(join(USER_UNIT_DIRS[2], FLASHBACK_POLKIT)),
                        false,
                    ),
                    Some(unit) => match exec_start(world, &unit)? {
                        Some((program, line)) => {
                            let search: Vec<String> =
                                SYSTEMD_EXEC_PATH.iter().map(|d| (*d).to_owned()).collect();
                            let found = programs::resolve(fs, &program, Some(&search))?;
                            (at(&unit, Some(line)), found != Resolution::Missing)
                        }
                        None => (Evidence::file(unit), false),
                    },
                };
                if !ok {
                    out.push(finding(
                        PolkitAgent::ID,
                        Severity::Error,
                        &[session],
                        format!("The i3 session has no polkit agent: {FLASHBACK_POLKIT} or the program it runs is missing, so administrative actions never ask for a password"),
                        vec![evidence],
                        PolkitAgent::FIX_CLASS,
                        format!(
                            "Install gnome-flashback: `{}`.",
                            Packager(world.inputs.system).install(&["gnome-flashback"])
                        ),
                    ));
                }
            }
            SessionType::Wayland => {
                let path = model.wm_path();
                let xwayland = super::xwayland::effective(world);
                let mut partial_evidence = None;
                let mut disabled_agents = Vec::new();
                let mut ok = false;
                for exec in programs::partial_execs(fs, model.spec.wm)? {
                    if !programs::polkit_partial(&exec.path) {
                        continue;
                    }
                    partial_evidence.get_or_insert_with(|| at(&exec.path, Some(exec.line)));
                    if programs::resolve(fs, &exec.program, path.as_deref())?.may_exist() {
                        if xwayland.mode == doctor_core::wm::xwayland::Mode::Disabled
                            && doctor_core::wm::xwayland::env_forces_x11(&exec.command)
                        {
                            let evidence = at(&exec.path, Some(exec.line));
                            if !disabled_agents.contains(&evidence) {
                                disabled_agents.push(evidence);
                            }
                        } else {
                            ok = true;
                        }
                    }
                }
                let started_agent = autostart
                    .iter()
                    .filter(|(s, _)| *s == session)
                    .flat_map(|(_, items)| items)
                    .filter(|item| item.started())
                    .filter_map(|item| item.winner.as_ref()?.program())
                    .any(|p| POLKIT_AGENTS.contains(&p.rsplit('/').next().unwrap_or_default()));
                if !ok && !started_agent {
                    let (message, evidence) = if disabled_agents.is_empty() {
                        let evidence = partial_evidence.unwrap_or_else(|| {
                            Evidence::file("/usr/share/regolith/sway/config.d/85_polkit")
                        });
                        (
                            "The sway session has no polkit agent: no installed polkit partial starts a program that exists, and no autostart entry starts one, so administrative actions never ask for a password",
                            vec![evidence],
                        )
                    } else {
                        let evidence = xwayland
                            .origin
                            .iter()
                            .map(|origin| at(&origin.path, Some(origin.line)))
                            .chain(disabled_agents)
                            .collect();
                        (
                            "The sway session has no polkit agent: its polkit partial forces an X11 backend while XWayland is disabled, so administrative actions never ask for a password",
                            evidence,
                        )
                    };
                    out.push(finding(
                        PolkitAgent::ID,
                        Severity::Error,
                        &[session],
                        message.to_owned(),
                        evidence,
                        PolkitAgent::FIX_CLASS,
                        format!(
                            "Install regolith-sway-polkit and the agent it starts: `{}`.",
                            Packager(world.inputs.system)
                                .install(&["regolith-sway-polkit", "mate-polkit-bin"])
                        ),
                    ));
                }
            }
        }
    }
    Ok(out)
}

/// SES-006's rule where the display manager cannot be told (and on rpm
/// systems): AccountsService's `Session=` and `XSession=` keys alone.
pub(super) fn accounts(world: &World) -> Result<Vec<Finding>, CheckError> {
    let fs = &world.inputs.fs;
    let Some(user) = &world.inputs.user else {
        return Ok(Vec::new());
    };
    let path = format!("/var/lib/AccountsService/users/{}", user.name);
    // AccountsService keeps its users directory readable by root only, so a
    // user's own run cannot tell which session is remembered and reports
    // nothing.
    let bytes = match fs.read(&path) {
        Ok(Some(bytes)) => bytes,
        Ok(None) => return Ok(Vec::new()),
        Err(FsError::Io { source, .. }) if source.kind() == ErrorKind::PermissionDenied => {
            return Ok(Vec::new());
        }
        Err(e) => return Err(e.into()),
    };
    let keys = KeyFile::parse_group(&bytes, "User");
    let sessions: Vec<Session> = world.models.iter().map(|m| m.spec.session).collect();
    let mut out = Vec::new();
    for key in ["Session", "XSession"] {
        let Some(entry) = keys.get(key) else {
            continue;
        };
        let name = entry.value.trim();
        if name.is_empty() {
            continue;
        }
        let regolith = world.accepts_session_name(name);
        let file_exists = fs.kind(format!("/usr/share/xsessions/{name}.desktop"))?
            == FileKind::File
            || fs.kind(format!("/usr/share/wayland-sessions/{name}.desktop"))? == FileKind::File;
        let message = if !regolith {
            format!(
                "AccountsService's {key}={name} makes the display manager start {name}, not a Regolith session, by default"
            )
        } else if !file_exists {
            format!(
                "AccountsService's {key}={name} names a session whose session file is gone, so the display manager falls back to another session"
            )
        } else {
            continue;
        };
        out.push(finding(
            AccountsSession::ID,
            Severity::Info,
            &sessions,
            message,
            vec![at(&path, Some(entry.line))],
            AccountsSession::FIX_CLASS,
            "Pick a Regolith session in the display manager's session menu at the next login.",
        ));
    }
    Ok(out)
}

/// SES-016.
pub(super) fn unreadable_settings(world: &World) -> Result<Vec<Finding>, CheckError> {
    use super::UnreadableSettings;
    use doctor_core::FsError;
    use doctor_core::session::settings::{Layer, Layers, wm_dir};
    use std::io::ErrorKind::PermissionDenied;

    let fs = &world.inputs.fs;
    let mut problems = std::collections::BTreeMap::<_, Vec<_>>::new();
    let cannot_enter = |dir: &str| {
        fs.kind(dir).ok() == Some(FileKind::Dir)
            && fs
                .canonical(dir)
                .ok()
                .flatten()
                .and_then(|path| fs.host_path(path).ok())
                .is_some_and(|host| {
                    std::fs::metadata(host.join("."))
                        .is_err_and(|error| error.kind() == PermissionDenied)
                })
    };
    for model in &world.models {
        let session = model.spec.session;
        let layers = Layers::from_vars(session, world.inputs.home.as_deref(), &model.env.session);
        for dir in layers.administrators {
            let wm = format!("{dir}/{}", wm_dir(session));
            let mut record = |path: String| {
                problems
                    .entry((dir.clone(), path))
                    .or_default()
                    .push(session);
            };
            if cannot_enter(&dir) {
                record(dir.clone());
                continue;
            }
            if cannot_enter(&wm) {
                record(wm.clone());
            } else {
                for name in ["config", "env"] {
                    let path = format!("{wm}/{name}");
                    if matches!(fs.open(&path), Err(FsError::Io { source, .. }) if source.kind() == PermissionDenied)
                    {
                        record(path);
                    }
                }
            }
            let path = format!("{dir}/Xresources");
            if matches!(fs.open(&path), Err(FsError::Io { source, .. }) if source.kind() == PermissionDenied)
            {
                record(path);
            }
        }
    }
    Ok(problems.into_iter().map(|((dir, path), sessions)| {
        let mut evidence = Evidence::file(&path);
        evidence.layer = Some(Layer::Administrator(dir).to_string());
        finding(
            UnreadableSettings::ID, Severity::Warning, &sessions,
            format!("The session cannot read administrator settings at {path}"),
            vec![evidence], UnreadableSettings::FIX_CLASS,
            format!("Ask an administrator to make {path} accessible. You can override the setting in your own user layer."),
        )
    }).collect())
}

/// Where a linked state folder ends up.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Repository {
    /// Inside a git directory: the `.git` directory itself.
    GitDir(String),
    /// In a git working tree: the folder that holds `.git` (a directory,
    /// or a file for worktrees and submodules).
    WorkTree(String),
}

/// The deepest symbolic link on the way from the home to `path`, the home
/// itself left out.
fn link_below(
    fs: &doctor_core::RootFs,
    home: &str,
    path: &str,
) -> Result<Option<String>, CheckError> {
    let Some(rest) = path.strip_prefix(&join(home, "")) else {
        return Ok(None);
    };
    let mut prefix = home.trim_end_matches('/').to_owned();
    let mut deepest = None;
    for part in rest.split('/').filter(|p| !p.is_empty()) {
        prefix.push('/');
        prefix.push_str(part);
        if fs.is_link(&prefix)? {
            deepest = Some(prefix.clone());
        }
    }
    Ok(deepest)
}

/// The git repository a resolved path lies in, if any.
fn repository(fs: &doctor_core::RootFs, target: &str) -> Result<Option<Repository>, CheckError> {
    if let Some(at) = target.find("/.git/").or_else(|| {
        target
            .ends_with("/.git")
            .then(|| target.len() - "/.git".len())
    }) {
        return Ok(Some(Repository::GitDir(
            target[..at + "/.git".len()].to_owned(),
        )));
    }
    let mut dir = Some(std::path::Path::new(target));
    while let Some(candidate) = dir {
        let name = candidate.to_string_lossy();
        if fs.entry_exists(join(&name, ".git"))? {
            return Ok(Some(Repository::WorkTree(name.into_owned())));
        }
        dir = candidate.parent();
    }
    Ok(None)
}

/// SES-008.
pub(super) fn linked_state(world: &World) -> Result<Vec<Finding>, CheckError> {
    let fs = &world.inputs.fs;
    let sessions: Vec<Session> = world.models.iter().map(|m| m.spec.session).collect();
    let Some(home) = world.inputs.home.as_deref() else {
        return Ok(Vec::new());
    };
    // One finding per link and repository, naming the outermost state
    // folder it covers.
    let mut found: Vec<(String, Repository, String, String)> = Vec::new();
    let mut state = vec![join(home, ".config/regolith3")];
    for model in &world.models {
        use doctor_core::session::settings::Layers;
        let layers = if model.builtin.is_some() {
            Layers::builtin(Some(home))
        } else {
            Layers::from_vars(model.spec.session, Some(home), &model.env.session)
        };
        if let Some(path) = layers.user_path("flags") {
            if !state.contains(&path) {
                state.push(path);
            }
        }
    }
    state.push(join(home, ".config/regolith3/kanshi/profiles"));
    for path in state {
        let boundary = if path.starts_with(&join(home, "")) {
            home
        } else {
            "/"
        };
        let Some(link) = link_below(fs, boundary, &path)? else {
            continue;
        };
        let Some(target) = fs.canonical(&path)? else {
            continue;
        };
        let target = target.to_string_lossy().into_owned();
        let Some(repo) = repository(fs, &target)? else {
            continue;
        };
        // A link that stays inside the repository its own folder is in
        // does not put the state there.
        let root = match &repo {
            Repository::GitDir(dir) | Repository::WorkTree(dir) => dir,
        };
        if link.starts_with(&join(root, "")) {
            continue;
        }
        if found.iter().any(|(l, r, _, _)| *l == link && *r == repo) {
            continue;
        }
        found.push((link, repo, path, target));
    }
    let mut out = Vec::new();
    for (link, repo, path, target) in found {
        let link_target = fs
            .canonical(&link)?
            .map(|t| t.to_string_lossy().into_owned())
            .unwrap_or_else(|| target.clone());
        let place = match &repo {
            Repository::GitDir(dir) => format!("into the git directory {dir}"),
            Repository::WorkTree(dir) => format!("into the git working tree {dir}"),
        };
        let message = if link == path {
            format!(
                "{path} is a symbolic link {place} ({link_target}); the session writes its state (first-login flags, kanshi profiles) there"
            )
        } else {
            format!(
                "{path} leads {place} through the symbolic link {link} ({link_target}); the session writes its state (first-login flags, kanshi profiles) there"
            )
        };
        out.push(finding(
            LinkedState::ID,
            Severity::Warning,
            &sessions,
            message,
            vec![Evidence::file(&link).with_note(link_target)],
            LinkedState::FIX_CLASS,
            format!(
                "Replace the link {link} with a real directory and keep only configuration in version control (link files rather than folders, for example with `stow --no-folding`)."
            ),
        ));
    }
    Ok(out)
}

/// Packages that count as Regolith components besides `regolith-*`.
const COMPONENTS: [&str; 7] = [
    "i3-wm",
    "ilia",
    "picom",
    "sway-regolith",
    "trawld",
    "i3xrocks",
    "regolith-rofication",
];

/// Fedora's names of components Debian names otherwise: Fedora's i3
/// package is `i3` (on Debian a metapackage that ships no program).
const FEDORA_COMPONENTS: [&str; 1] = ["i3"];

fn is_component(package: &str, system: PackageSystem) -> bool {
    package.starts_with("regolith-")
        || COMPONENTS.contains(&package)
        || (system == PackageSystem::Rpm && FEDORA_COMPONENTS.contains(&package))
}

/// The most of a started script the doctor reads to see what it runs.
const SCRIPT_LIMIT: u64 = 256 * 1024;

/// A program a session starts.
struct Started {
    /// Where it leads inside the root, links followed.
    path: String,
    /// The installed package that ships it.
    owner: Option<String>,
    /// Its text when it is a script (`#!`), comment lines left out.
    script: Option<String>,
}

/// The programs each installed session starts, by the session model: the
/// session's launcher, its session script and its window manager, the
/// programs the window manager's partials start with `exec`, and the
/// autostart entries that start in the session.
struct Starts(Vec<(Session, Vec<Started>)>);

impl Starts {
    fn read(world: &World) -> Result<Starts, CheckError> {
        let fs = &world.inputs.fs;
        let fallback = dm_path(world)?;
        let autostart = world.autostart()?;
        let mut out = Vec::new();
        for model in &world.models {
            let spec = model.spec;
            let wm_path = model.wm_path().unwrap_or_else(|| fallback.clone());
            let session_path = model.session_path().unwrap_or_else(|| fallback.clone());
            let mut named: Vec<(String, &[String])> = vec![
                (spec.launcher.to_owned(), &session_path),
                (spec.session_script.to_owned(), &session_path),
                (spec.wm.to_owned(), &wm_path),
            ];
            for exec in programs::partial_execs(fs, spec.wm)? {
                named.push((exec.program, &wm_path));
            }
            for (session, items) in &autostart {
                if *session != spec.session {
                    continue;
                }
                for item in items.iter().filter(|i| i.started()) {
                    if let Some(program) = item.winner.as_ref().and_then(|e| e.program()) {
                        named.push((program, &session_path));
                    }
                }
            }
            let mut started: Vec<Started> = Vec::new();
            for (name, search) in named {
                let Resolution::Found(found) = programs::resolve(fs, &name, Some(search))? else {
                    continue;
                };
                let path = canonical(world, &found)?.unwrap_or(found);
                if started.iter().any(|s| s.path == path) {
                    continue;
                }
                started.push(Started {
                    owner: world.inputs.owner(&path)?,
                    script: script(world, &path)?,
                    path,
                });
            }
            out.push((spec.session, started));
        }
        Ok(Starts(out))
    }

    /// The sessions that run a crashed program: those that start the
    /// executable, start a script that runs it by its path, or start a
    /// program of the package that crashed. Every session when none is
    /// known to run it.
    fn running(&self, executables: &[String], package: &str) -> Vec<Session> {
        let runs = |s: &Started| {
            executables.iter().any(|exe| {
                s.path == *exe || s.script.as_deref().is_some_and(|t| names_path(t, exe))
            }) || s.owner.as_deref() == Some(package)
        };
        let found: Vec<Session> = self
            .0
            .iter()
            .filter(|(_, started)| started.iter().any(runs))
            .map(|(session, _)| *session)
            .collect();
        if found.is_empty() {
            self.0.iter().map(|(session, _)| *session).collect()
        } else {
            found
        }
    }
}

/// Where a path leads inside the root, links followed; `None` when it
/// leads nowhere or the doctor may not look.
fn canonical(world: &World, path: &str) -> Result<Option<String>, CheckError> {
    match world.inputs.fs.canonical(path) {
        Ok(found) => Ok(found.map(|p| p.to_string_lossy().into_owned())),
        Err(FsError::Io { source, .. }) if source.kind() == ErrorKind::PermissionDenied => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// A program's text when it is a script, comment lines left out; `None`
/// for a binary or a file the doctor may not read.
fn script(world: &World, path: &str) -> Result<Option<String>, CheckError> {
    use std::io::Read;
    let mut file = match world.inputs.fs.open(path) {
        Ok(Some(file)) => file,
        Ok(None) => return Ok(None),
        Err(FsError::Io { source, .. }) if source.kind() == ErrorKind::PermissionDenied => {
            return Ok(None);
        }
        Err(e) => return Err(e.into()),
    };
    let mut bytes = Vec::new();
    if (&mut file).take(2).read_to_end(&mut bytes).is_err() || bytes != b"#!" {
        return Ok(None);
    }
    if file.take(SCRIPT_LIMIT).read_to_end(&mut bytes).is_err() {
        return Ok(None);
    }
    let text = String::from_utf8_lossy(&bytes);
    Ok(Some(
        text.lines()
            .filter(|l| !l.trim_start().starts_with('#'))
            .collect::<Vec<_>>()
            .join("\n"),
    ))
}

/// Whether `text` names `path` as a whole word: `/usr/bin/picom`, not
/// `/usr/bin/picom-trans` or `/opt/usr/bin/picom`.
fn names_path(text: &str, path: &str) -> bool {
    let word = |c: char| c.is_ascii_alphanumeric() || "._+-/".contains(c);
    !path.is_empty()
        && text.match_indices(path).any(|(i, _)| {
            !text[..i].chars().next_back().is_some_and(word)
                && !text[i + path.len()..].chars().next().is_some_and(word)
        })
}

/// The sessions crashes are tagged with, worked out once a component's
/// crash turns up.
struct Running<'w> {
    world: &'w World,
    starts: Option<Starts>,
}

impl<'w> Running<'w> {
    fn new(world: &'w World) -> Self {
        Running {
            world,
            starts: None,
        }
    }

    /// The sessions that run the program a crash record names.
    fn sessions(
        &mut self,
        executable: Option<&str>,
        package: &str,
    ) -> Result<Vec<Session>, CheckError> {
        let mut executables = Vec::new();
        if let Some(exe) = executable {
            executables.push(exe.to_owned());
            if let Some(path) = canonical(self.world, exe)? {
                if path != exe {
                    executables.push(path);
                }
            }
        }
        if self.starts.is_none() {
            self.starts = Some(Starts::read(self.world)?);
        }
        let starts = self.starts.as_ref().expect("read above");
        Ok(starts.running(&executables, package))
    }
}

/// SES-009.
pub(super) fn crashes(world: &World) -> Result<Vec<Finding>, CheckError> {
    let mut running = Running::new(world);
    let system = world.inputs.system;
    let mut out = Vec::new();
    for report in apport::reports(&world.inputs.fs)? {
        let owner = match &report.executable {
            Some(exe) => world.inputs.owner(exe)?,
            None => None,
        };
        let Some(package) = owner.or_else(|| report.package_name().map(str::to_owned)) else {
            continue;
        };
        if !is_component(&package, system) {
            continue;
        }
        let what = report.executable.clone().unwrap_or_else(|| package.clone());
        let recorded = report.package_version().unwrap_or("unknown");
        let installed = world
            .inputs
            .installed
            .get(&package)
            .map_or("not installed", String::as_str);
        let mut message = format!(
            "{what} ({package}) left a {} report",
            report.problem_type.as_deref().unwrap_or("crash")
        );
        if let Some(date) = &report.date {
            message.push_str(&format!(" on {date}"));
        }
        if let Some(signal) = &report.signal {
            message.push_str(&format!(" (signal {signal})"));
        }
        message.push_str(&format!(
            "; the report records version {recorded}, installed is {installed}"
        ));
        if report.uploaded {
            message.push_str("; it was uploaded");
        } else if report.upload {
            message.push_str("; it is queued for upload");
        }
        let mut evidence = Evidence::file(&report.path)
            .with_note(format!("recorded {recorded}, installed {installed}"));
        evidence.package = Some(package.clone());
        let sessions = running.sessions(report.executable.as_deref(), &package)?;
        out.push(finding(
            CrashReports::ID,
            Severity::Warning,
            &sessions,
            message,
            vec![evidence],
            CrashReports::FIX_CLASS,
            format!("Read the report with `apport-cli {}` and report the crash upstream if it recurs on the installed version; remove the report once handled.", report.path),
        ));
    }
    if system == PackageSystem::Rpm {
        let problems = abrt::problems(&world.inputs.fs)?;
        abrt_reports(world, &mut running, &problems, &mut out)?;
        coredumps(world, &mut running, &problems, &mut out)?;
    }
    Ok(out)
}

/// The package that crashed: the installed package owning the executable,
/// else the one the record names.
fn crashed_package(
    world: &World,
    executable: Option<&str>,
    named: Option<&str>,
) -> Result<Option<String>, CheckError> {
    let owner = match executable {
        Some(exe) => world.inputs.owner(exe)?,
        None => None,
    };
    Ok(owner.or_else(|| named.map(str::to_owned)))
}

/// A Unix time in seconds as the messages print it.
fn date(seconds: i64) -> String {
    Utc::from_unix(seconds).rfc3339()
}

/// SES-009 on rpm systems: ABRT's problem directories.
fn abrt_reports(
    world: &World,
    running: &mut Running<'_>,
    problems: &[abrt::Problem],
    out: &mut Vec<Finding>,
) -> Result<(), CheckError> {
    for problem in problems {
        let Some(package) = crashed_package(
            world,
            problem.executable.as_deref(),
            problem.package.as_deref(),
        )?
        else {
            continue;
        };
        if !is_component(&package, PackageSystem::Rpm) {
            continue;
        }
        let what = problem
            .executable
            .clone()
            .unwrap_or_else(|| package.clone());
        let recorded = problem.version.as_deref().unwrap_or("unknown");
        let installed = world
            .inputs
            .installed
            .get(&package)
            .map_or("not installed", String::as_str);
        let mut message = format!(
            "{what} ({package}) left an ABRT {} report",
            problem.kind.as_deref().unwrap_or("crash")
        );
        if let Some(time) = problem.last_occurrence.or(problem.time) {
            match problem.count {
                Some(count) if count > 1 => {
                    message.push_str(&format!(", {count} times, last on {}", date(time)))
                }
                _ => message.push_str(&format!(" on {}", date(time))),
            }
        }
        if let Some(reason) = &problem.reason {
            message.push_str(&format!(" ({reason})"));
        }
        message.push_str(&format!(
            "; the report records version {recorded}, installed is {installed}"
        ));
        let mut evidence = Evidence::file(&problem.dir)
            .with_note(format!("recorded {recorded}, installed {installed}"));
        evidence.package = Some(package.clone());
        let sessions = running.sessions(problem.executable.as_deref(), &package)?;
        out.push(finding(
            CrashReports::ID,
            Severity::Warning,
            &sessions,
            message,
            vec![evidence],
            CrashReports::FIX_CLASS,
            format!(
                "Read the report with `abrt info {0}` and report the crash upstream if it recurs on the installed version; remove the report with `abrt remove {0}` once handled.",
                problem.dir
            ),
        ));
    }
    Ok(())
}

/// SES-009 on rpm systems: systemd-coredump's records of crashes of the
/// installed versions, one finding per component and executable. A crash
/// from before the package's installation was of an earlier version; one
/// ABRT made a report of is reported as that report.
fn coredumps(
    world: &World,
    running: &mut Running<'_>,
    problems: &[abrt::Problem],
    out: &mut Vec<Finding>,
) -> Result<(), CheckError> {
    let fs = &world.inputs.fs;
    let installed_at: BTreeMap<String, i64> = installed::rpm_packages(fs)?
        .map(|packages| {
            packages
                .iter()
                .filter_map(|p| Some((p.name.clone(), p.install_time?)))
                .collect()
        })
        .unwrap_or_default();
    let mut groups: BTreeMap<(String, String), Vec<coredump::Coredump>> = BTreeMap::new();
    for dump in coredump::coredumps(fs)? {
        let Some(package) = crashed_package(
            world,
            dump.executable.as_deref(),
            dump.package_name.as_deref(),
        )?
        else {
            continue;
        };
        if !is_component(&package, PackageSystem::Rpm) {
            continue;
        }
        let reported = problems
            .iter()
            .any(|p| p.pid.is_some() && p.pid == dump.pid && p.executable == dump.executable);
        let earlier = installed_at
            .get(&package)
            .is_some_and(|&since| (dump.time / 1_000_000) < since.max(0) as u64);
        if reported || earlier {
            continue;
        }
        let what = dump.executable.clone().unwrap_or_else(|| package.clone());
        groups.entry((package, what)).or_default().push(dump);
    }
    for ((package, what), dumps) in groups {
        let last = dumps.last().expect("a group has a crash");
        let recorded = last.package_version.as_deref().unwrap_or("unknown");
        let installed = world
            .inputs
            .installed
            .get(&package)
            .map_or("not installed", String::as_str);
        let when = date((last.time / 1_000_000) as i64);
        let mut message = if dumps.len() > 1 {
            format!(
                "{what} ({package}) crashed {} times, last on {when}",
                dumps.len()
            )
        } else {
            format!("{what} ({package}) crashed on {when}")
        };
        if let Some(signal) = &last.signal {
            message.push_str(&format!(" (signal {signal})"));
        }
        message.push_str(&format!(
            "; systemd-coredump records version {recorded}, installed is {installed}"
        ));
        let pid = last.pid.as_deref().unwrap_or("?");
        let mut evidence = Evidence::file(&last.journal).with_note(format!(
            "COREDUMP_PID={pid}, recorded {recorded}, installed {installed}"
        ));
        evidence.package = Some(package.clone());
        let sessions = running.sessions(last.executable.as_deref(), &package)?;
        out.push(finding(
            CrashReports::ID,
            Severity::Warning,
            &sessions,
            message,
            vec![evidence],
            CrashReports::FIX_CLASS,
            format!(
                "Read the last crash with `coredumpctl info {pid}` (`coredumpctl list {what}` lists them all) and report it upstream if it recurs on the installed version."
            ),
        ));
    }
    Ok(())
}

/// The link that enables systemd-oomd.
const OOMD_ENABLED: &str = "/etc/systemd/system/multi-user.target.wants/systemd-oomd.service";

/// SES-010.
pub(super) fn oomd(world: &World) -> Result<Vec<Finding>, CheckError> {
    let fs = &world.inputs.fs;
    if !fs.entry_exists(OOMD_ENABLED)? {
        return Ok(Vec::new());
    }
    let sessions: Vec<Session> = world.models.iter().map(|m| m.spec.session).collect();
    let mut out = Vec::new();
    for unit in ["user@.service", "-.slice"] {
        let mut by_name: std::collections::BTreeMap<String, String> = Default::default();
        for dir in [
            "/etc/systemd/system",
            "/run/systemd/system",
            "/usr/local/lib/systemd/system",
            "/usr/lib/systemd/system",
        ] {
            let dropins = format!("{dir}/{unit}.d");
            for name in fs.read_dir(&dropins)? {
                if name.ends_with(".conf") && !by_name.contains_key(&name) {
                    by_name.insert(name.clone(), format!("{dropins}/{name}"));
                }
            }
        }
        let mut last: std::collections::BTreeMap<&str, (String, String, u32)> = Default::default();
        for path in by_name.values() {
            let text = fs.read_to_string(path)?.unwrap_or_default();
            for (i, line) in text.lines().enumerate() {
                for key in ["ManagedOOMMemoryPressure", "ManagedOOMSwap"] {
                    if let Some(value) = line
                        .trim()
                        .strip_prefix(key)
                        .and_then(|r| r.strip_prefix('='))
                    {
                        last.insert(key, (value.trim().to_owned(), path.clone(), i as u32 + 1));
                    }
                }
            }
        }
        for (key, (value, path, line)) in last {
            if value != "kill" {
                continue;
            }
            out.push(finding(
                Oomd::ID,
                Severity::Info,
                &sessions,
                format!("systemd-oomd is enabled and {key}=kill covers {unit}, so under memory pressure it kills the whole session, not one program"),
                vec![at(&path, Some(line))],
                Oomd::FIX_CLASS,
                format!("To keep the session alive, override it in /etc/systemd/system/{unit}.d/ with `{key}=auto`, or disable systemd-oomd."),
            ));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use doctor_core::rpmdb;
    use doctor_core::session::coredump::MESSAGE_ID;
    use doctor_core::testutil::{Rpm, RpmFile, TempTree, journal_file, rpm_database};
    use doctor_core::{Check, Context, RootFs};

    use super::*;

    #[test]
    fn builtin_sessions_need_their_scripts_and_programs() {
        use crate::session::SessionFiles;
        use crate::session::fixture::{builtin, run};

        for version in ["0.9.6-1regolith-jammy", "1.0.5-1regolith-jammy"] {
            assert!(
                run(&SessionFiles, &builtin(version)).is_empty(),
                "{version}"
            );
        }
        for (path, session, message) in [
            (
                "/usr/bin/regolith-session-init",
                Session::I3,
                "The window-manager script /usr/bin/regolith-session-init is missing",
            ),
            (
                "/usr/bin/regolith-session",
                Session::I3,
                "The launcher the session file's Exec names,",
            ),
            (
                "/usr/share/gnome-session/sessions/regolith.session",
                Session::I3,
                "gnome-session's session file /usr/share/gnome-session/sessions/regolith.session is missing",
            ),
            (
                "/usr/bin/sway-regolith",
                Session::Sway,
                "The window manager",
            ),
        ] {
            let tree = builtin("0.9.6-1regolith-jammy");
            std::fs::remove_file(tree.path(path)).unwrap();
            let findings = run(&SessionFiles, &tree);
            assert_eq!(findings.len(), 1, "{path}: {findings:?}");
            assert_eq!(findings[0].sessions, [session]);
            assert!(findings[0].message.contains(message), "{findings:?}");
        }
    }
    const MACHINE: &str = "9c3b3d5554084989a752c32291c948bd";

    #[test]
    fn unreadable_settings_reports_files_and_unsearchable_subdirectories() {
        use crate::session::UnreadableSettings;

        let tree = TempTree::new();
        let layer = "/etc/xdg/regolith3";
        let resources = format!("{layer}/Xresources");
        let config = format!("{layer}/i3/config");
        let env = format!("{layer}/i3/env");
        let sway = format!("{layer}/sway");
        let x11_layer = "/etc/xdg/xdg-regolith-x11/regolith3";
        tree.file(
            "/usr/share/xsessions/regolith-x11.desktop",
            "[Desktop Entry]\n",
        );
        tree.file(
            "/usr/share/wayland-sessions/regolith-wayland.desktop",
            "[Desktop Entry]\n",
        );
        tree.file(
            "/var/lib/dpkg/status",
            "Package: regolith-session-flashback\nStatus: install ok installed\nArchitecture: all\nVersion: 1\n\nPackage: regolith-session-sway\nStatus: install ok installed\nArchitecture: all\nVersion: 1\n",
        );
        tree.file(&resources, "wm.gaps: 1\n");
        tree.file(&config, "");
        tree.file(&env, "GTK_THEME=Adwaita\n");
        tree.file(&format!("{x11_layer}/Xresources"), "wm.gaps: 2\n");
        tree.dir(&sway);
        let locked = [resources.as_str(), &config, &env, &sway, x11_layer];
        for path in locked {
            std::fs::set_permissions(tree.path(path), std::fs::Permissions::from_mode(0o000))
                .unwrap();
        }
        let cx = Context::new(RootFs::new(tree.root()).unwrap());
        let findings = UnreadableSettings.run(&cx).unwrap();
        for path in locked {
            std::fs::set_permissions(tree.path(path), std::fs::Permissions::from_mode(0o700))
                .unwrap();
        }
        let both = &[Session::I3, Session::Sway][..];
        let i3 = &[Session::I3][..];
        let sway_session = &[Session::Sway][..];
        let expected = [
            (locked[0], both, layer),
            (locked[1], i3, layer),
            (locked[2], i3, layer),
            (locked[3], sway_session, layer),
            (x11_layer, i3, x11_layer),
        ];
        assert_eq!(findings.len(), expected.len(), "{findings:#?}");
        for (finding, (path, sessions, dir)) in findings.iter().zip(expected) {
            assert_eq!(finding.severity, Severity::Warning);
            assert_eq!(finding.sessions, sessions);
            assert_eq!(finding.evidence[0].path.as_deref(), Some(path));
            assert_eq!(
                finding.evidence[0].layer,
                Some(format!("administrator {dir}"))
            );
        }
    }

    /// The i3 partial regolith-wm-config ships to start the compositor.
    const COMPOSITOR_PARTIAL: &str = "set_from_resource $wm.program.compositor wm.program.compositor /usr/share/regolith-compositor/init\nexec_always --no-startup-id regolith-compositor-stop-replaced; $wm.program.compositor\n";

    /// A Fedora system with both Regolith sessions, `extra` installed,
    /// and the window managers on disk.
    fn fedora(extra: Vec<Rpm>) -> TempTree {
        let mut packages = vec![
            Rpm::regolith("regolith-session-flashback")
                .with_files(vec![RpmFile::regular("/usr/bin/regolith-session-x11", "")]),
            Rpm::regolith("regolith-session-sway").with_files(vec![RpmFile::regular(
                "/usr/bin/regolith-session-wayland",
                "",
            )]),
            Rpm::new("i3").with_files(vec![
                RpmFile::regular("/usr/bin/i3", ""),
                RpmFile::regular("/usr/bin/i3bar", ""),
            ]),
            Rpm::regolith("sway-regolith").with_files(vec![RpmFile::regular("/usr/bin/sway", "")]),
        ];
        packages.extend(extra);
        let tree = TempTree::new();
        tree.file("/etc/os-release", "ID=fedora\nVERSION_ID=44\n")
            .file(rpmdb::PATHS[0], rpm_database(&packages))
            .file("/etc/machine-id", format!("{MACHINE}\n"));
        program(&tree, "/usr/bin/i3", "\x7fELF");
        program(&tree, "/usr/bin/i3bar", "\x7fELF");
        program(&tree, "/usr/bin/sway", "\x7fELF");
        tree
    }

    fn program(tree: &TempTree, path: &str, text: &str) {
        tree.file(path, text);
        std::fs::set_permissions(tree.path(path), std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// systemd-coredump records of these executables, one second apart.
    fn crashed(tree: &TempTree, exes: &[&str]) {
        let entries: Vec<(u64, Vec<(&str, String)>)> = exes
            .iter()
            .enumerate()
            .map(|(i, exe)| {
                let micros = (1_000 + i as u64) * 1_000_000;
                (
                    micros,
                    vec![
                        ("MESSAGE_ID", MESSAGE_ID.to_owned()),
                        ("COREDUMP_EXE", (*exe).to_owned()),
                        ("COREDUMP_PID", (100 + i).to_string()),
                        ("COREDUMP_SIGNAL_NAME", "SIGABRT".to_owned()),
                        ("COREDUMP_TIMESTAMP", micros.to_string()),
                    ],
                )
            })
            .collect();
        tree.file(
            &format!("/var/log/journal/{MACHINE}/system.journal"),
            journal_file(&entries, false, &[]),
        );
    }

    /// `(executable, sessions)` of every SES-009 finding.
    fn tagged(tree: &TempTree) -> Vec<(String, Vec<Session>)> {
        let cx = Context::new(RootFs::new(tree.root()).unwrap());
        let mut out: Vec<(String, Vec<Session>)> = super::super::CrashReports
            .run(&cx)
            .unwrap()
            .into_iter()
            .map(|f| {
                let exe = f.message.split(' ').next().unwrap().to_owned();
                (exe, f.sessions)
            })
            .collect();
        out.sort();
        out
    }

    #[test]
    fn picom_started_by_the_i3_compositor_partial_is_an_i3_crash() {
        let tree = fedora(vec![
            Rpm::new("picom").with_files(vec![RpmFile::regular("/usr/bin/picom", "")]),
            Rpm::regolith("regolith-compositor-picom-glx").with_files(vec![RpmFile::regular(
                "/usr/share/regolith-compositor/init",
                "",
            )]),
        ]);
        tree.file(
            "/usr/share/regolith/i3/config.d/80_compositor",
            COMPOSITOR_PARTIAL,
        );
        program(&tree, "/usr/bin/picom", "\x7fELF");
        program(
            &tree,
            "/usr/share/regolith-compositor/init",
            "#!/bin/bash\n# picom runs in regolith-compositor-picom.service\nif [[ \"${1-}\" == \"--foreground\" ]]; then\n  exec /usr/bin/picom --config \"$config\"\nfi\n",
        );
        crashed(&tree, &["/usr/bin/picom", "/usr/bin/picom"]);
        assert_eq!(
            tagged(&tree),
            [("/usr/bin/picom".to_owned(), vec![Session::I3])]
        );
    }

    #[test]
    fn a_window_manager_and_its_own_programs_crash_in_their_session() {
        let tree = fedora(Vec::new());
        crashed(&tree, &["/usr/bin/i3bar", "/usr/bin/sway", "/usr/bin/i3"]);
        assert_eq!(
            tagged(&tree),
            [
                ("/usr/bin/i3".to_owned(), vec![Session::I3]),
                // Not started by name; the i3 package ships it.
                ("/usr/bin/i3bar".to_owned(), vec![Session::I3]),
                ("/usr/bin/sway".to_owned(), vec![Session::Sway]),
            ]
        );
    }

    #[test]
    fn common_partials_run_in_both_and_unknown_programs_count_for_both() {
        let tree = fedora(vec![
            Rpm::regolith("regolith-rofication")
                .with_files(vec![RpmFile::regular("/usr/bin/rofication-daemon", "")]),
            Rpm::regolith("regolith-powerd")
                .with_files(vec![RpmFile::regular("/usr/libexec/regolith-powerd", "")]),
        ]);
        tree.file(
            "/usr/share/regolith/common/config.d/82_rofication-ilia",
            "set_from_resource $wm.program.notifications wm.program.notifications /usr/bin/rofication-daemon\nexec --no-startup-id $wm.program.notifications\n",
        );
        program(&tree, "/usr/bin/rofication-daemon", "\x7fELF");
        program(&tree, "/usr/libexec/regolith-powerd", "\x7fELF");
        crashed(
            &tree,
            &["/usr/bin/rofication-daemon", "/usr/libexec/regolith-powerd"],
        );
        assert_eq!(
            tagged(&tree),
            [
                (
                    "/usr/bin/rofication-daemon".to_owned(),
                    vec![Session::I3, Session::Sway]
                ),
                // No session is known to start it: every session.
                (
                    "/usr/libexec/regolith-powerd".to_owned(),
                    vec![Session::I3, Session::Sway]
                ),
            ]
        );
    }

    #[test]
    fn an_autostart_entry_counts_where_it_starts() {
        let tree = fedora(vec![
            Rpm::regolith("regolith-inputd")
                .with_files(vec![RpmFile::regular("/usr/bin/regolith-inputd", "")]),
        ]);
        program(&tree, "/usr/bin/regolith-inputd", "\x7fELF");
        tree.file(
            "/etc/xdg/autostart/regolith-inputd.desktop",
            "[Desktop Entry]\nType=Application\nName=inputd\nExec=regolith-inputd\nOnlyShowIn=sway;\n",
        );
        crashed(&tree, &["/usr/bin/regolith-inputd"]);
        assert_eq!(
            tagged(&tree),
            [("/usr/bin/regolith-inputd".to_owned(), vec![Session::Sway])]
        );
    }

    #[test]
    fn a_path_is_named_as_a_whole_word() {
        let text = "exec /usr/bin/picom --config x\nfoo=\"/usr/bin/picom\"";
        assert!(names_path(text, "/usr/bin/picom"));
        assert!(names_path("/usr/bin/picom", "/usr/bin/picom"));
        assert!(!names_path("exec /usr/bin/picom-trans", "/usr/bin/picom"));
        assert!(!names_path("exec /opt/usr/bin/picom", "/usr/bin/picom"));
        assert!(!names_path("exec /usr/bin/picom.real", "/usr/bin/picom"));
        assert!(!names_path("anything", ""));
    }

    /// An ABRT problem directory with these items.
    fn abrt(tree: &TempTree, dir: &str, items: &[(&str, &str)]) {
        for (name, value) in items {
            tree.file(&format!("/var/spool/abrt/{dir}/{name}"), value);
        }
    }

    /// The messages of every SES-009 finding, sorted.
    fn messages(tree: &TempTree) -> Vec<String> {
        let cx = Context::new(RootFs::new(tree.root()).unwrap());
        let mut out: Vec<String> = super::super::CrashReports
            .run(&cx)
            .unwrap()
            .into_iter()
            .map(|f| f.message)
            .collect();
        out.sort();
        out
    }

    #[test]
    fn abrt_reports_of_regolith_and_of_others() {
        let tree = fedora(vec![
            Rpm::regolith("regolith-powerd"),
            Rpm::new("gnome-session").with_files(vec![RpmFile::regular(
                "/usr/libexec/gnome-session-init-worker",
                "",
            )]),
        ]);
        // A report ABRT made three times, of a package it named but whose
        // executable it did not record.
        abrt(
            &tree,
            "ccpp-2026-12-04-10:38:19.1-42",
            &[
                ("type", "CCpp"),
                ("pkg_name", "regolith-powerd"),
                ("count", "3"),
                ("time", "1764844699"),
                ("pkg_version", "0.11.0"),
                ("pkg_release", "1.fc44"),
            ],
        );
        // A second gnome-session for the same user aborts: not Regolith's.
        abrt(
            &tree,
            "ccpp-2026-12-04-11:00:00.1-43",
            &[
                ("type", "CCpp"),
                ("executable", "/usr/libexec/gnome-session-init-worker"),
                ("reason", "gnome-session-init-worker killed by SIGABRT"),
            ],
        );
        // A program no package owns, of no named package.
        abrt(
            &tree,
            "ccpp-3",
            &[("type", "CCpp"), ("executable", "/home/me/bin/tool")],
        );
        assert_eq!(
            messages(&tree),
            [
                "regolith-powerd (regolith-powerd) left an ABRT CCpp report, 3 times, last on 2025-12-04T10:38:19Z; the report records version 0.11.0-1.fc44, installed is 1.0-1.fc44"
            ]
        );
    }

    #[test]
    fn coredumps_without_a_signal_and_of_programs_that_are_not_regoliths() {
        let tree = fedora(vec![Rpm::new("gnome-session").with_files(vec![
            RpmFile::regular("/usr/libexec/gnome-session-init-worker", ""),
        ])]);
        let entries: Vec<(u64, Vec<(&str, String)>)> = [
            ("/usr/bin/i3", None),
            ("/usr/libexec/gnome-session-init-worker", Some("SIGABRT")),
            ("/home/me/bin/tool", Some("SIGSEGV")),
        ]
        .iter()
        .enumerate()
        .map(|(i, (exe, signal))| {
            let micros = (2_000_000_000 + i as u64) * 1_000_000;
            let mut fields = vec![
                ("MESSAGE_ID", MESSAGE_ID.to_owned()),
                ("COREDUMP_EXE", (*exe).to_owned()),
                ("COREDUMP_PID", (200 + i).to_string()),
                ("COREDUMP_TIMESTAMP", micros.to_string()),
            ];
            if let Some(signal) = signal {
                fields.push(("COREDUMP_SIGNAL_NAME", (*signal).to_owned()));
            }
            (micros, fields)
        })
        .collect();
        tree.file(
            &format!("/var/log/journal/{MACHINE}/system.journal"),
            journal_file(&entries, true, &[]),
        );
        assert_eq!(
            messages(&tree),
            [
                "/usr/bin/i3 (i3) crashed on 2033-05-18T03:33:20Z; systemd-coredump records version unknown, installed is 1.0-1.fc44"
            ]
        );
    }
}
