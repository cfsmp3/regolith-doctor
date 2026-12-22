//! The daemons started by Regolith, and the fallback D-Bus can activate.

use crate::gsettings::{self, Origin, Settings};
use crate::rootfs::FsError;
use crate::wm::{self, Config, Exec, File, partials::Folder};
use crate::xres::session as xres;
use crate::{Evidence, Session};

use super::autostart::{self, Item};
use super::dbus::{self, Service};
use super::notify::{DAEMONS, ROFICATION, ROFICATION_PARTIAL};
use super::programs::{self, Resolution};
use super::settings::Layers;
use super::{Inputs, SessionModel};

/// Schema controlling Flashback's notification module.
pub const FLASHBACK_SCHEMA: &str = "org.gnome.gnome-flashback";
/// Boolean key enabling the module.
pub const FLASHBACK_KEY: &str = "notifications";
const FLASHBACK: &str = "gnome-flashback";

/// What starts a daemon.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    /// The enabled GNOME Flashback module and the setting that enabled it.
    Flashback(Origin),
    /// An exec in a selected Rofication partial.
    Partial,
    /// An exec elsewhere in the window manager configuration.
    Exec,
    /// A started autostart entry, by desktop-file ID.
    Autostart(String),
    /// The first D-Bus activation service.
    Service,
}

/// One daemon and the location responsible for its selection.
#[derive(Debug, Clone)]
pub struct Daemon {
    /// The program's base name, or the module name for Flashback.
    pub name: String,
    /// The resolved executable inside the root, if started as a program.
    pub program_path: Option<String>,
    /// What starts the daemon.
    pub source: Source,
    /// The deciding file and its line, when applicable.
    pub evidence: Evidence,
}

impl Daemon {
    /// The configuration file that chose this daemon.
    pub fn file(&self) -> &str {
        self.evidence
            .path
            .as_deref()
            .expect("daemon evidence has a file")
    }
}

/// Which daemon takes notifications.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Owner {
    /// The Flashback module takes the name before the other daemons.
    Flashback,
    /// Rofication is the only candidate.
    Rofication,
    /// All candidates are daemons other than Rofication.
    Other,
    /// Rofication and other daemons start.
    Ambiguous,
    /// No daemon starts or can be activated.
    None,
}

/// The notification inputs read for each installed session.
pub struct Chain {
    /// Notification service entries in D-Bus search order.
    pub services: Vec<Service>,
    /// Notification chains for the installed Regolith sessions.
    pub sessions: Vec<SessionChain>,
}

/// Notification ownership and consumers in one session.
pub struct SessionChain {
    /// The installed session.
    pub session: Session,
    /// Daemons that start, in source and then reading order.
    pub started: Vec<Daemon>,
    /// The daemon the first service can activate.
    pub activation: Option<Daemon>,
    /// Autostart entries, for proposing user overrides.
    pub autostart: Vec<Item>,
    /// What removed the daemon, if the name has no owner.
    pub no_owner: Vec<Evidence>,
    /// The viewer bindings that can run, with their origins.
    pub viewers: Vec<(String, Evidence)>,
    /// Whether the Rofication daemon can be located on the session's PATH.
    pub rofication_on_path: bool,
    /// Whether the effective resource explicitly turns off XWayland.
    pub xwayland_disabled: bool,
}

impl SessionChain {
    /// The daemon that owns the name, independent of platform compatibility.
    pub fn owner(&self) -> Owner {
        owner(self.candidates())
    }

    /// The started daemons, or the activatable daemon when nothing starts.
    pub fn candidates(&self) -> &[Daemon] {
        if self.started.is_empty() {
            self.activation.as_slice()
        } else {
            &self.started
        }
    }

    /// Whether the session itself starts Rofication.
    pub fn starts_rofication(&self) -> bool {
        self.started.iter().any(|daemon| daemon.name == ROFICATION)
    }
}

fn owner(candidates: &[Daemon]) -> Owner {
    if candidates
        .iter()
        .any(|d| matches!(d.source, Source::Flashback(_)))
    {
        Owner::Flashback
    } else if candidates.is_empty() {
        Owner::None
    } else if candidates.iter().all(|d| d.name == ROFICATION) {
        Owner::Rofication
    } else if candidates.iter().any(|d| d.name == ROFICATION) {
        Owner::Ambiguous
    } else {
        Owner::Other
    }
}

impl Chain {
    /// Reads the ownership and consumers of the given installed sessions.
    pub fn read(inputs: &Inputs, models: &[SessionModel]) -> Result<Self, FsError> {
        let services: Vec<_> = dbus::services_in_priority_order(inputs)?
            .into_iter()
            .filter(|s| s.name == dbus::NOTIFICATIONS)
            .collect();
        let wm = wm::World::read(&inputs.fs, inputs.home.as_deref());
        let sessions = models
            .iter()
            .map(|model| read_session(inputs, model, &wm, services.first()))
            .collect::<Result<_, _>>()?;
        Ok(Self { services, sessions })
    }
}

/// The settings layers the session reads its resources from: the fixed
/// directory of a builtin launcher, else the layers of the session's own
/// `XDG_CONFIG_DIRS` and `XDG_CONFIG_HOME`.
pub fn settings_layers(inputs: &Inputs, model: &SessionModel) -> Layers {
    let home = inputs.home.as_deref();
    if model.builtin.is_some() {
        Layers::builtin(home)
    } else {
        Layers::from_vars(model.spec.session, home, &model.env.session)
    }
}

fn flashback(inputs: &Inputs, model: &SessionModel) -> Result<Option<Daemon>, FsError> {
    if model.spec.session != Session::I3
        || !gsettings::sessions(&inputs.fs)?
            .iter()
            .any(|info| info.session == Session::I3 && info.requires(FLASHBACK))
    {
        return Ok(None);
    }
    let settings = Settings::load(&inputs.fs, inputs.home.as_deref())?;
    let Some((schema, key)) = settings.key(FLASHBACK_SCHEMA, FLASHBACK_KEY) else {
        return Ok(None);
    };
    let resolved = settings.resolve(
        schema,
        schema.path.as_deref().unwrap_or("/"),
        key,
        &model.desktops,
    );
    Ok(
        (resolved.value == crate::gvariant::Value::Bool(true)).then(|| Daemon {
            name: FLASHBACK.to_owned(),
            program_path: None,
            evidence: at(resolved.origin.path(), resolved.origin.line()),
            source: Source::Flashback(resolved.origin),
        }),
    )
}

fn at(path: &str, line: Option<u32>) -> Evidence {
    let mut evidence = Evidence::file(path);
    evidence.line = line;
    evidence
}

fn known(name: &str) -> bool {
    name == ROFICATION || DAEMONS.contains(&name) || matches!(name, "swaync" | "fnott")
}

fn resolve(
    inputs: &Inputs,
    path: Option<&[String]>,
    program: &str,
    source: Source,
    evidence: Evidence,
) -> Result<Option<Daemon>, FsError> {
    let name = wm::base_name(program);
    if matches!(name, "" | "true" | "false" | ":") {
        return Ok(None);
    }
    let Resolution::Found(program_path) = programs::resolve(&inputs.fs, program, path)? else {
        return Ok(None);
    };
    Ok(Some(Daemon {
        name: name.to_owned(),
        program_path: Some(program_path),
        source,
        evidence,
    }))
}

fn partial(file: &File, session: Session) -> bool {
    use Folder::{ShippedCommon, ShippedSession, UserCommon, UserSession};
    match (file.name(), file.folder) {
        ("82_rofication-ilia", Some(ShippedCommon | UserCommon | UserSession)) => true,
        ("82_rofication", Some(ShippedSession | UserCommon | UserSession)) => {
            session == Session::I3
        }
        _ => false,
    }
}

fn location(origin: &wm::Origin) -> Evidence {
    at(&origin.path, Some(origin.line))
}

fn resource_for_exec<'a>(
    config: &'a Config,
    exec: &Exec,
    startup: Option<&wm::Startup>,
    words: usize,
) -> Option<&'a wm::Origin> {
    let (text, substitutions) = if let Some(startup) = startup {
        (&startup.command, &startup.substitutions)
    } else {
        let statement = config
            .statements
            .iter()
            .find(|s| (s.file, s.line) == (exec.file, exec.line))?;
        (&statement.text, &statement.substitutions)
    };
    let ranges = wm::lines::split_arg_ranges(text);
    let program = ranges.get(ranges.len().checked_sub(words)?)?;
    substitutions.iter().find_map(|sub| {
        if sub.span.start >= program.end || sub.span.end <= program.start {
            return None;
        }
        config
            .variables
            .get(sub.definition)?
            .resource
            .as_ref()?
            .source
            .as_ref()
    })
}

fn read_session(
    inputs: &Inputs,
    model: &SessionModel,
    wm: &wm::World,
    service: Option<&Service>,
) -> Result<SessionChain, FsError> {
    let session = model.spec.session;
    let config =
        wm.config_ignoring_resources(&inputs.fs, session, &["i3-wm.program.notifications"]);
    let path = model.session_path();
    let path = path.as_deref();
    let fs = &inputs.fs;
    let autostart = autostart::evaluate(inputs, model)?;
    let mut started: Vec<_> = flashback(inputs, model)?.into_iter().collect();
    let mut no_owner = Vec::new();
    for from_partial in [true, false] {
        for exec in &config.execs {
            let file = &config.files[exec.file];
            if partial(file, session) != from_partial {
                continue;
            }
            let startup = config
                .startup
                .iter()
                .find(|s| (s.file, s.line) == (exec.file, exec.line));
            let command = startup.map_or(exec.command.as_str(), |s| &s.command);
            let words = wm::program_words(command);
            let Some(program) = words.first() else {
                continue;
            };
            if !from_partial && !known(wm::base_name(program)) {
                continue;
            }
            let resource = from_partial
                .then(|| resource_for_exec(&config, exec, startup, words.len()))
                .flatten();
            let evidence = resource.map_or_else(|| location(&exec.origin), location);
            let source = if from_partial {
                Source::Partial
            } else {
                Source::Exec
            };
            if let Some(daemon) = resolve(inputs, path, program, source, evidence)? {
                started.push(daemon);
            } else if let Some(resource) = resource {
                no_owner.extend([location(resource), location(&exec.origin)]);
            } else if from_partial
                && matches!(file.folder, Some(Folder::UserCommon | Folder::UserSession))
            {
                no_owner.extend([Evidence::file(&file.path), location(&exec.origin)]);
            }
        }
    }
    for file in config
        .files
        .iter()
        .filter(|f| partial(f, session) && !f.replaces.is_empty())
    {
        if !config
            .execs
            .iter()
            .any(|e| config.files[e.file].path == file.path)
        {
            no_owner.push(Evidence::file(&file.path));
        }
    }
    for off in &config.switch_offs {
        if off
            .replaces
            .iter()
            .any(|path| super::notify::rofication_partials(session).contains(&path.as_str()))
        {
            no_owner.push(Evidence::file(&off.path));
        }
    }
    for item in autostart.iter().filter(|item| item.started()) {
        let Some(entry) = &item.winner else { continue };
        let Some(program) = entry.program() else {
            continue;
        };
        if known(wm::base_name(&program)) {
            if let Some(daemon) = resolve(
                inputs,
                path,
                &program,
                Source::Autostart(item.id.clone()),
                at(&entry.path, entry.keys.get("Exec").map(|e| e.line)),
            )? {
                started.push(daemon);
            }
        }
    }
    let activation = if let Some(service) = service {
        if let Some(program) = &service.program {
            resolve(
                inputs,
                path,
                program,
                Source::Service,
                at(&service.path, Some(service.line)),
            )?
        } else {
            None
        }
    } else {
        None
    };
    if no_owner.is_empty() {
        no_owner.push(Evidence::file(ROFICATION_PARTIAL));
    }
    let mut viewers = Vec::new();
    for bind in config
        .bindings
        .iter()
        .filter(|bind| partial(&config.files[bind.file], session))
    {
        let (keyword, command) = wm::lines::first_word(&bind.command);
        if keyword != "exec" && keyword != "exec_always" {
            continue;
        }
        let words = wm::program_words(command);
        let Some(program) = words.first() else {
            continue;
        };
        let name = wm::base_name(program);
        let viewer = name == "rofication-gui"
            || (name == "ilia"
                && words[1..]
                    .windows(2)
                    .any(|p| p[0] == "-p" && p[1] == "notifications"));
        if viewer && matches!(programs::resolve(fs, program, path)?, Resolution::Found(_)) {
            viewers.push((name.to_owned(), location(&bind.origin)));
        }
    }
    let resources = xres::resolve_in(fs, wm.home(), session, &settings_layers(inputs, model));
    let xwayland_disabled = resources
        .lookup(b"wm.xwayland.mode")
        .is_some_and(|value| value.definition.value.trim_ascii() == b"disable");
    let rofication_on_path = matches!(
        programs::resolve(fs, ROFICATION, path)?,
        Resolution::Found(_)
    );
    Ok(SessionChain {
        session,
        started,
        activation,
        autostart,
        no_owner,
        viewers,
        rofication_on_path,
        xwayland_disabled,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::tests::{read_inputs, sway_tree};
    use crate::session::{BUILTIN_SPECS, Builtin};
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn builtin_notification_resources_use_the_fixed_settings_directory() {
        let tree = sway_tree();
        tree.file(
            "/etc/os-release",
            "ID=ubuntu\nVERSION_ID=22.04\nVERSION_CODENAME=jammy\n",
        )
        .file(
            BUILTIN_SPECS[1].session_file,
            "[Desktop Entry]\nExec=/usr/bin/gnome-session --builtin --session=regolith-wayland\n",
        )
        .file(
            "/etc/environment",
            "XDG_CONFIG_HOME=/home/u/settings\nXDG_CONFIG_DIRS=/etc/site\n",
        )
        .file(
            "/etc/site/regolith3/Xresources",
            "wm.xwayland.mode: enable\n",
        )
        .file(
            "/home/u/settings/regolith3/Xresources",
            "wm.xwayland.mode: enable\n",
        )
        .file(
            "/home/u/.config/regolith3/Xresources",
            "wm.xwayland.mode: disable\n",
        );
        let inputs = read_inputs(&tree, Some("/home/u"), None);
        let models = SessionModel::all(&inputs).unwrap();
        assert_eq!(models[0].builtin, Some(Builtin::V31));
        assert!(Chain::read(&inputs, &models).unwrap().sessions[0].xwayland_disabled);
    }

    #[test]
    fn an_autostart_read_failure_is_returned_to_the_caller() {
        let tree = sway_tree();
        let file = "/etc/xdg/autostart/dunst.desktop";
        tree.link(file, file);
        let inputs = read_inputs(&tree, Some("/home/u"), None);
        let models = SessionModel::all(&inputs).unwrap();
        let error = Chain::read(&inputs, &models)
            .err()
            .expect("autostart link loop");
        assert!(error.to_string().contains(file), "{error}");
    }

    #[test]
    fn a_selected_partial_starts_its_resource_program_before_other_execs() {
        let tree = sway_tree();
        tree.file(
            "/etc/regolith/sway/config",
            "include $(/usr/bin/regolith-wm-partials sway)\n",
        )
        .file(ROFICATION_PARTIAL, "exec /usr/bin/rofication-daemon\n")
        .file(
            "/home/u/.config/regolith3/common-wm/config.d/82_rofication-ilia",
            "set_from_resource $daemon local.notify rofication-daemon\nexec $daemon\n",
        )
        .file(
            "/home/u/.config/regolith3/sway/config.d/10_mako",
            "exec /usr/bin/mako\n",
        )
        .file("/home/u/.Xresources", "local.notify: /usr/bin/dunst\n");
        for executable in [
            "/usr/bin/dunst",
            "/usr/bin/mako",
            "/usr/bin/rofication-daemon",
        ] {
            tree.file(executable, "#!/bin/sh\n");
            std::fs::set_permissions(
                tree.path(executable),
                std::fs::Permissions::from_mode(0o755),
            )
            .unwrap();
        }
        let inputs = read_inputs(&tree, Some("/home/u"), None);
        let models = SessionModel::all(&inputs).unwrap();
        let chain = Chain::read(&inputs, &models).unwrap();
        assert_eq!(chain.sessions.len(), 1);
        let sway = &chain.sessions[0];
        assert_eq!(sway.owner(), Owner::Other);
        let [dunst, mako]: &[Daemon; 2] = sway
            .started
            .as_slice()
            .try_into()
            .expect("expected dunst and mako");
        assert_eq!(
            (&*dunst.name, dunst.file(), dunst.evidence.line),
            ("dunst", "/home/u/.Xresources", Some(1))
        );
        assert_eq!((&*mako.name, &mako.source), ("mako", &Source::Exec));
    }
}
