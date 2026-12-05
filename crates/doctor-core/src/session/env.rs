//! A session's environment, in layers, with the origin of every value.
//!
//! | layer | built from |
//! |---|---|
//! | systemd | `HOME`, `USER`, `LOGNAME` and `SHELL` of the user's passwd entry |
//! | environment.d | [`envd`](super::envd) |
//! | login environment | the display manager, pam, shell profiles, the X11 session's Xsession additions and the launcher |
//! | window manager additions | the session's environment file, and on sway the session script's exports |
//!
//! The **session scope** (the user manager, the session leader, autostart
//! entries, services started through D-Bus or systemd) sees the first
//! three: every variable the login environment sets replaces the user
//! manager's, except `NOTIFY_SOCKET`, `XDG_SEAT`, `XDG_SESSION_ID` and
//! `XDG_VTNR`. The **window manager scope** adds the fourth.
//!
//! The login environment is assembled in this order: the display
//! manager's variables, then pam (`/etc/security/pam_env.conf`,
//! `/etc/environment`, `~/.pam_environment`), which win over the display
//! manager's, then on X11 the profiles Xsession reads, Xsession's
//! `XDG_CONFIG_DIRS`/`XDG_DATA_DIRS` additions and the launcher, and on
//! Wayland the launcher and then the profiles of the user's login shell.

use std::collections::BTreeMap;

use super::{Inputs, SessionType, Spec, X11Startup, envd, envfile, join, pam, shell};
use crate::installed::PackageSystem;
use crate::rootfs::{FileKind, FsError};

/// Where a value came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Layer {
    /// The user manager's own variables.
    Systemd,
    /// An `environment.d` file.
    EnvironmentD,
    /// The display manager.
    DisplayManager,
    /// pam_env's files.
    Pam,
    /// A shell profile.
    Profile,
    /// The X11 session's Xsession additions to the XDG directory lists.
    Xsession,
    /// The session's launcher.
    Launcher,
    /// The session's environment file.
    EnvFile,
    /// The sway session script's own exports.
    SessionScript,
}

impl Layer {
    /// The layer's name.
    pub fn as_str(self) -> &'static str {
        match self {
            Layer::Systemd => "systemd",
            Layer::EnvironmentD => "environment.d",
            Layer::DisplayManager => "display-manager",
            Layer::Pam => "pam",
            Layer::Profile => "profile",
            Layer::Xsession => "xsession",
            Layer::Launcher => "launcher",
            Layer::EnvFile => "env-file",
            Layer::SessionScript => "session-script",
        }
    }

    /// Whether the layer is built in: it names no file.
    pub fn is_builtin(self) -> bool {
        matches!(
            self,
            Layer::Systemd | Layer::DisplayManager | Layer::Launcher | Layer::Pam
        )
    }
}

/// One assignment that contributed to a value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Origin {
    /// Its layer.
    pub layer: Layer,
    /// The file, for every layer that reads one (pam's included, although
    /// it is reported as built in).
    pub path: Option<String>,
    /// The line, when there is one.
    pub line: Option<u32>,
}

impl Origin {
    fn builtin(layer: Layer) -> Self {
        Origin {
            layer,
            path: None,
            line: None,
        }
    }

    fn file(layer: Layer, path: &str, line: Option<u32>) -> Self {
        Origin {
            layer,
            path: Some(path.to_owned()),
            line,
        }
    }

    /// The file and line, when both are known.
    pub fn at(&self) -> Option<(&str, u32)> {
        Some((self.path.as_deref()?, self.line?))
    }
}

/// A variable's value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    /// Known.
    Set(String),
    /// Assigned by a line the doctor cannot follow.
    Unknown,
}

impl Value {
    /// The text, when known.
    pub fn text(&self) -> Option<&str> {
        match self {
            Value::Set(text) => Some(text),
            Value::Unknown => None,
        }
    }
}

/// A variable with its value and origin chain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Var {
    /// The value.
    pub value: Value,
    /// Every assignment that contributed, in the order they applied.
    pub origin: Vec<Origin>,
}

impl Var {
    /// The assignment that gave the value its last form.
    pub fn last(&self) -> Option<&Origin> {
        self.origin.last()
    }
}

/// The variables of one scope.
pub type Vars = BTreeMap<String, Var>;

/// Which scope.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    /// What the user manager and everything it starts see.
    Session,
    /// What the window manager and its children see.
    WindowManager,
}

/// Variables the session leader does not hand to the user manager.
pub const NOT_UPLOADED: [&str; 4] = ["NOTIFY_SOCKET", "XDG_SEAT", "XDG_SESSION_ID", "XDG_VTNR"];

/// Xsession's snippet that adds the session's XDG directories.
pub const XSESSION_XDG: &str = "/etc/X11/Xsession.d/60x11-common_xdg_path";

/// What Fedora's Xsession sources before it starts the session.
pub const XINITRC_COMMON: &str = "/etc/X11/xinit/xinitrc-common";

/// The `PATH` GDM gives a session before pam_env and the profiles change
/// it: its `default-path` build option, as Fedora builds it (gdm 50.3,
/// Fedora 44) and as Debian and Ubuntu build it (gdm3 50, Ubuntu 26.04),
/// read from each one's gdm-session-worker.
pub fn display_manager_path(system: PackageSystem) -> &'static str {
    match system {
        PackageSystem::Rpm => "/usr/local/bin:/usr/bin",
        PackageSystem::Dpkg => "/usr/local/bin:/usr/bin:/bin:/usr/games",
    }
}

/// A session's environment.
#[derive(Debug, Clone)]
pub struct Environment {
    /// The session scope.
    pub session: Vars,
    /// The window manager scope.
    pub window_manager: Vars,
    /// The user manager's own variables.
    pub base: BTreeMap<String, String>,
    /// What the generator computed.
    pub envd: envd::Outcome,
    /// The login environment.
    pub login: Vars,
    /// The profile files the session reads, in order, whether or not they
    /// exist.
    pub profiles: Vec<String>,
    /// The session's environment file.
    pub env_file: Option<String>,
}

impl Environment {
    /// Works out a session's environment. `desktops` is its desktop list;
    /// `named` whether the session file names it.
    pub fn build(
        inputs: &Inputs,
        spec: &Spec,
        desktops: &[String],
        named: bool,
    ) -> Result<Environment, FsError> {
        let fs = &inputs.fs;
        let home = inputs.home.as_deref();
        let mut base = BTreeMap::new();
        if let Some(home) = home {
            base.insert("HOME".to_owned(), home.to_owned());
        }
        if let Some(user) = &inputs.user {
            base.insert("HOME".to_owned(), user.home.clone());
            base.insert("USER".to_owned(), user.name.clone());
            base.insert("LOGNAME".to_owned(), user.name.clone());
            base.insert("SHELL".to_owned(), user.shell.clone());
        }
        let envd = envd::generate(fs, home, &base)?;

        let mut login = Builder::new(&base);
        // The display manager.
        login.set(
            "PATH",
            Value::Set(display_manager_path(inputs.system).to_owned()),
            Origin::builtin(Layer::DisplayManager),
            false,
        );
        login.set(
            "XDG_SESSION_TYPE",
            Value::Set(
                match spec.kind {
                    SessionType::X11 => "x11",
                    SessionType::Wayland => "wayland",
                }
                .to_owned(),
            ),
            Origin::builtin(Layer::DisplayManager),
            false,
        );
        for name in ["XDG_SESSION_DESKTOP", "DESKTOP_SESSION"] {
            login.set(
                name,
                Value::Set(spec.name.to_owned()),
                Origin::builtin(Layer::DisplayManager),
                false,
            );
        }
        if named {
            login.set(
                "XDG_CURRENT_DESKTOP",
                Value::Set(desktops.join(":")),
                Origin::builtin(Layer::DisplayManager),
                false,
            );
        }
        // pam.
        let mut pam_files: Vec<(String, bool)> = vec![
            ("/etc/security/pam_env.conf".to_owned(), true),
            ("/etc/environment".to_owned(), false),
        ];
        if let Some(path) = inputs.in_home(".pam_environment") {
            pam_files.push((path, true));
        }
        for (path, conf) in pam_files {
            let Some(text) = fs.read_to_string(&path)? else {
                continue;
            };
            let settings = if conf {
                pam::parse_conf(&text)
            } else {
                pam::parse_environment(&text)
            };
            for setting in settings {
                let value = setting.value.map_or(Value::Unknown, Value::Set);
                login.set(
                    &setting.name,
                    value,
                    Origin::file(Layer::Pam, &path, Some(setting.line)),
                    false,
                );
            }
        }
        let profiles = profile_files(inputs, spec)?;
        match spec.kind {
            SessionType::X11 => {
                login.read_profiles(inputs, &profiles)?;
                if inputs.x11_startup == X11Startup::Xsession {
                    login.xsession_dirs();
                }
                login.launcher(spec);
            }
            SessionType::Wayland => {
                login.launcher(spec);
                login.read_profiles(inputs, &profiles)?;
            }
        }
        let login = login.vars;

        let mut session: Vars = base
            .iter()
            .map(|(name, value)| {
                (
                    name.clone(),
                    Var {
                        value: Value::Set(value.clone()),
                        origin: vec![Origin::builtin(Layer::Systemd)],
                    },
                )
            })
            .collect();
        for (name, (value, steps)) in &envd.vars {
            let origin = steps
                .iter()
                .map(|&i| {
                    let step = &envd.steps[i];
                    Origin::file(Layer::EnvironmentD, &step.path, Some(step.line))
                })
                .collect();
            session.insert(
                name.clone(),
                Var {
                    value: Value::Set(value.clone()),
                    origin,
                },
            );
        }
        for (name, var) in &login {
            if !NOT_UPLOADED.contains(&name.as_str()) {
                session.insert(name.clone(), var.clone());
            }
        }

        let mut wm = Builder {
            vars: session.clone(),
            base: &base,
        };
        let env_file = inputs.in_home(spec.env_file);
        if let Some(path) = &env_file {
            if let Some(bytes) = fs.read(path)? {
                wm.env_file(path, &bytes);
            }
        }
        if spec.kind == SessionType::Wayland {
            let script = Origin::file(Layer::SessionScript, spec.session_script, None);
            let java = "_JAVA_AWT_WM_NONREPARENTING";
            if wm.vars.get(java).is_none_or(|v| v.value.text() == Some("")) {
                wm.set(java, Value::Set("1".to_owned()), script.clone(), false);
            }
            wm.set(
                "XDG_CURRENT_DESKTOP",
                Value::Set(spec.default_desktops.join(":")),
                script,
                false,
            );
        }
        Ok(Environment {
            session,
            window_manager: wm.vars,
            base,
            envd,
            login,
            profiles,
            env_file,
        })
    }

    /// The variables of a scope.
    pub fn scope(&self, scope: Scope) -> &Vars {
        match scope {
            Scope::Session => &self.session,
            Scope::WindowManager => &self.window_manager,
        }
    }

    /// A variable's known value in the session scope.
    pub fn session_value(&self, name: &str) -> Option<&str> {
        self.session.get(name).and_then(|v| v.value.text())
    }

    /// `PATH`'s entries in a scope: absolute entries only, in order;
    /// `None` when its value is not known. An unset `PATH` has none.
    pub fn path(&self, scope: Scope) -> Option<Vec<String>> {
        match self.scope(scope).get("PATH").map(|v| &v.value) {
            None => Some(Vec::new()),
            Some(Value::Unknown) => None,
            Some(Value::Set(text)) => Some(
                text.split(':')
                    .filter(|e| e.starts_with('/'))
                    .map(str::to_owned)
                    .collect(),
            ),
        }
    }
}

/// The profile files a session reads, in order.
pub fn profile_files(inputs: &Inputs, spec: &Spec) -> Result<Vec<String>, FsError> {
    let fs = &inputs.fs;
    let mut system = vec!["/etc/profile".to_owned()];
    for name in fs.read_dir("/etc/profile.d")? {
        if name.ends_with(".sh") && !name.starts_with('.') {
            system.push(format!("/etc/profile.d/{name}"));
        }
    }
    let home = |rel: &str| inputs.in_home(rel);
    let mut files = Vec::new();
    match (spec.kind, inputs.x11_startup) {
        (SessionType::X11, X11Startup::Xsession) => {
            files.extend(system);
            files.extend(home(".profile"));
            files.push("/etc/xprofile".to_owned());
            files.extend(home(".xprofile"));
            files.extend(home(".xsessionrc"));
        }
        // xinitrc-common sources the locale and ~/.profile, then Xsession
        // starts the session with `exec -l $SHELL -c`.
        (SessionType::X11, X11Startup::Xinit) => {
            files.push("/etc/profile.d/lang.sh".to_owned());
            files.extend(home(".profile"));
            files.extend(login_profiles(inputs, system)?);
        }
        (SessionType::Wayland, _) => files.extend(login_profiles(inputs, system)?),
    }
    Ok(files)
}

/// The profiles the user's login shell reads, `system` being
/// `/etc/profile` and `/etc/profile.d/*.sh`.
fn login_profiles(inputs: &Inputs, system: Vec<String>) -> Result<Vec<String>, FsError> {
    let fs = &inputs.fs;
    let home = |rel: &str| inputs.in_home(rel);
    let mut files = Vec::new();
    match login_shell(&inputs.shell()) {
        Shell::Bash => {
            files.extend(system);
            for rel in [".bash_profile", ".bash_login", ".profile"] {
                if let Some(path) = home(rel) {
                    if fs.kind(&path)? == FileKind::File {
                        files.push(path);
                        break;
                    }
                }
            }
        }
        Shell::Zsh => {
            files.extend(home(".zshenv"));
            files.extend(home(".zprofile"));
        }
        Shell::None => {}
        Shell::Sh => {
            files.extend(system);
            files.extend(home(".profile"));
        }
    }
    Ok(files)
}

/// How a login shell reads profiles.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shell {
    /// bash.
    Bash,
    /// zsh.
    Zsh,
    /// `nologin` or `false`: no shell at all.
    None,
    /// Anything else, taken to behave like `sh`.
    Sh,
}

/// The kind of a login shell, from its path.
pub fn login_shell(path: &str) -> Shell {
    match path.rsplit('/').next().unwrap_or_default() {
        "bash" => Shell::Bash,
        "zsh" => Shell::Zsh,
        "nologin" | "false" => Shell::None,
        _ => Shell::Sh,
    }
}

/// A scope being assembled.
struct Builder<'a> {
    vars: Vars,
    /// What expansions fall back to.
    base: &'a BTreeMap<String, String>,
}

impl<'a> Builder<'a> {
    fn new(base: &'a BTreeMap<String, String>) -> Self {
        Builder {
            vars: Vars::new(),
            base,
        }
    }

    /// Assigns a value. `extends`: the value builds on the variable's
    /// earlier value, so its origin chain continues.
    fn set(&mut self, name: &str, value: Value, origin: Origin, extends: bool) {
        let mut chain = match (extends, self.vars.get(name)) {
            (true, Some(var)) => var.origin.clone(),
            (true, None) if self.base.contains_key(name) => {
                vec![Origin::builtin(Layer::Systemd)]
            }
            _ => Vec::new(),
        };
        chain.push(origin);
        self.vars.insert(
            name.to_owned(),
            Var {
                value,
                origin: chain,
            },
        );
    }

    /// A variable's value for a shell: `Some(Some(v))` set, `Some(None)`
    /// unset, `None` not known.
    fn lookup(&self, name: &str) -> Option<Option<String>> {
        match self.vars.get(name) {
            Some(var) => var.value.text().map(|t| Some(t.to_owned())),
            None => Some(self.base.get(name).cloned()),
        }
    }

    fn read_profiles(&mut self, inputs: &Inputs, files: &[String]) -> Result<(), FsError> {
        for path in files {
            let Some(text) = inputs.fs.read_to_string(path)? else {
                continue;
            };
            for line in shell::parse(&text) {
                match line {
                    shell::Line::Assign { name, value, line } => {
                        let extends = shell::refers_to(&value, &name);
                        let result = shell::evaluate(&value, &|n| self.lookup(n));
                        self.set(
                            &name,
                            result.map_or(Value::Unknown, Value::Set),
                            Origin::file(Layer::Profile, path, Some(line)),
                            extends,
                        );
                    }
                    shell::Line::PathIfExists { dir, line } => {
                        let Some(home) = inputs.home.as_deref() else {
                            continue;
                        };
                        let full = join(home, &dir);
                        if inputs.fs.kind(&full)? != FileKind::Dir {
                            continue;
                        }
                        let value = match self.lookup("PATH") {
                            Some(path) => {
                                Value::Set(format!("{full}:{}", path.unwrap_or_default()))
                            }
                            None => Value::Unknown,
                        };
                        self.set(
                            "PATH",
                            value,
                            Origin::file(Layer::Profile, path, Some(line)),
                            true,
                        );
                    }
                }
            }
        }
        Ok(())
    }

    /// Xsession's snippet: `/etc/xdg/xdg-$DESKTOP_SESSION` first in
    /// `XDG_CONFIG_DIRS` and `/usr/share/$DESKTOP_SESSION` first in
    /// `XDG_DATA_DIRS`, each when not already in it, with the defaults for
    /// empty lists.
    fn xsession_dirs(&mut self) {
        let origin = Origin::file(Layer::Xsession, XSESSION_XDG, None);
        let session = match self.lookup("DESKTOP_SESSION") {
            Some(Some(s)) if !s.is_empty() => s,
            Some(_) => return,
            None => {
                for name in ["XDG_CONFIG_DIRS", "XDG_DATA_DIRS"] {
                    self.set(name, Value::Unknown, origin.clone(), true);
                }
                return;
            }
        };
        let own = format!("/etc/xdg/xdg-{session}");
        match self.lookup("XDG_CONFIG_DIRS") {
            None => self.set("XDG_CONFIG_DIRS", Value::Unknown, origin.clone(), true),
            Some(None) => self.set(
                "XDG_CONFIG_DIRS",
                Value::Set(format!("{own}:/etc/xdg")),
                origin.clone(),
                false,
            ),
            Some(Some(v)) if v.is_empty() => self.set(
                "XDG_CONFIG_DIRS",
                Value::Set(format!("{own}:/etc/xdg")),
                origin.clone(),
                false,
            ),
            Some(Some(v)) if !v.contains(&own) => self.set(
                "XDG_CONFIG_DIRS",
                Value::Set(format!("{own}:{v}")),
                origin.clone(),
                true,
            ),
            Some(Some(_)) => {}
        }
        if session == "gnome" {
            return;
        }
        let data = format!("/usr/share/{session}");
        let (current, fresh) = match self.lookup("XDG_DATA_DIRS") {
            None => {
                self.set("XDG_DATA_DIRS", Value::Unknown, origin, true);
                return;
            }
            Some(Some(v)) if !v.is_empty() => (v, false),
            Some(_) => (super::DEFAULT_DATA_DIRS.to_owned(), true),
        };
        if !current.contains(&data) {
            self.set(
                "XDG_DATA_DIRS",
                Value::Set(format!("{data}:{current}")),
                origin,
                !fresh,
            );
        } else if fresh {
            self.set("XDG_DATA_DIRS", Value::Set(current), origin, false);
        }
    }

    /// The launcher: the default desktop list when `XDG_CURRENT_DESKTOP`
    /// is unset or empty, and the session's XDG directory first in
    /// `XDG_CONFIG_DIRS` when it is not listed.
    fn launcher(&mut self, spec: &Spec) {
        let origin = Origin::builtin(Layer::Launcher);
        match self.lookup("XDG_CURRENT_DESKTOP") {
            Some(None) => self.set(
                "XDG_CURRENT_DESKTOP",
                Value::Set(spec.default_desktops.join(":")),
                origin.clone(),
                false,
            ),
            Some(Some(v)) if v.is_empty() => self.set(
                "XDG_CURRENT_DESKTOP",
                Value::Set(spec.default_desktops.join(":")),
                origin.clone(),
                false,
            ),
            _ => {}
        }
        match self.lookup("XDG_CONFIG_DIRS") {
            None => {}
            Some(current) => {
                let current = current.unwrap_or_default();
                let listed = format!(":{current}:").contains(&format!(":{}:", spec.xdg_dir));
                if !listed {
                    let rest = if current.is_empty() {
                        super::DEFAULT_CONFIG_DIRS.to_owned()
                    } else {
                        current.clone()
                    };
                    self.set(
                        "XDG_CONFIG_DIRS",
                        Value::Set(format!("{}:{rest}", spec.xdg_dir)),
                        origin,
                        !current.is_empty(),
                    );
                }
            }
        }
    }

    /// The session's environment file, read as systemd's
    /// `EnvironmentFile=` reads it: no expansion, an assignment without a
    /// value sets the variable to the empty string, invalid names are
    /// dropped, and a file with a NUL byte, or a name or value that is not
    /// valid UTF-8, is ignored whole.
    fn env_file(&mut self, path: &str, bytes: &[u8]) {
        if bytes.contains(&0) {
            return;
        }
        let assignments = envfile::parse(bytes);
        let clean = assignments.iter().all(|a| {
            std::str::from_utf8(&a.name).is_ok()
                && a.value
                    .as_deref()
                    .is_none_or(|v| std::str::from_utf8(v).is_ok())
        });
        if !clean {
            return;
        }
        for a in assignments {
            if !envfile::is_valid_name(&a.name) {
                continue;
            }
            let name = a.name_str();
            let value = String::from_utf8(a.value.unwrap_or_default()).unwrap_or_default();
            self.set(
                &name,
                Value::Set(value),
                Origin::file(Layer::EnvFile, path, Some(a.line)),
                false,
            );
        }
    }
}
