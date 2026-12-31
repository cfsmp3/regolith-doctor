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

use super::{Builtin, Inputs, SessionType, Spec, X11Startup, envd, envfile, join, pam, shell};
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
        Self::with_layout(inputs, spec, desktops, named, None)
    }

    pub(super) fn with_layout(
        inputs: &Inputs,
        spec: &Spec,
        desktops: &[String],
        named: bool,
        builtin: Option<Builtin>,
    ) -> Result<Environment, FsError> {
        Self::build_scopes(inputs, spec, desktops, named, builtin, true)
    }

    pub(super) fn build_scopes(
        inputs: &Inputs,
        spec: &Spec,
        desktops: &[String],
        named: bool,
        builtin: Option<Builtin>,
        window_manager: bool,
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

        let mut inherited: Vars = base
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
            inherited.insert(
                name.clone(),
                Var {
                    value: Value::Set(value.clone()),
                    origin,
                },
            );
        }
        let session = if builtin.is_some() {
            login.clone()
        } else {
            for (name, var) in &login {
                if !NOT_UPLOADED.contains(&name.as_str()) {
                    inherited.insert(name.clone(), var.clone());
                }
            }
            inherited.clone()
        };

        let mut wm = Builder {
            vars: session.clone(),
            base: &base,
        };
        let env_file = builtin
            .is_none()
            .then(|| inputs.in_home(spec.env_file))
            .flatten();
        if window_manager {
            if let Some(path) = &env_file {
                if let Some(bytes) = fs.read(path)? {
                    wm.env_file(path, &bytes);
                }
            }
        }
        if window_manager && builtin.is_none() {
            let layers =
                super::settings::Layers::from_vars(spec.session, inputs.home.as_deref(), &session);
            let wm_dir = super::settings::wm_dir(spec.session);
            for (dir, _) in layers.priority().rev() {
                let path = format!("{dir}/{wm_dir}/env");
                if let Ok(Some(bytes)) = fs.read(&path) {
                    for (line, name, value) in session_exports(&bytes) {
                        if wm.vars.get(name).is_some_and(|var| {
                            var.value.text() == Some(value)
                                && var.last().and_then(Origin::at) == Some((&path, line))
                        }) {
                            continue;
                        }
                        wm.set(
                            name,
                            Value::Set(value.to_owned()),
                            Origin::file(Layer::SessionScript, &path, Some(line)),
                            false,
                        );
                    }
                }
            }
        }
        if spec.kind == SessionType::Wayland {
            let script = Origin::file(Layer::SessionScript, spec.session_script, None);
            if let Some(release) = builtin {
                for name in envd.vars.keys() {
                    if let Some(var) = inherited.remove(name) {
                        wm.vars.insert(name.clone(), var);
                    }
                }
                if release == Builtin::V31 {
                    wm.set(
                        "XDG_CURRENT_DESKTOP",
                        Value::Set(spec.default_desktops.join(":")),
                        script,
                        false,
                    );
                }
            } else {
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

pub(crate) fn session_exports(bytes: &[u8]) -> impl Iterator<Item = (u32, &str, &str)> {
    bytes
        .split(|&byte| byte == b'\n')
        .enumerate()
        .filter_map(|(index, bytes)| {
            let line = std::str::from_utf8(bytes).ok()?;
            let (name, value) = line.split_once('=')?;
            let mut chars = name.bytes();
            if !chars
                .next()
                .is_some_and(|c| c.is_ascii_alphabetic() || c == b'_')
                || !chars.all(|c| c.is_ascii_alphanumeric() || c == b'_')
                || matches!(
                    name,
                    "BASHOPTS" | "BASH_VERSINFO" | "EUID" | "PPID" | "SHELLOPTS" | "UID"
                )
            {
                return None;
            }
            let unquoted = ['\'', '"'].into_iter().find_map(|quote| {
                let inner = value.strip_prefix(quote)?.strip_suffix(quote)?;
                (!inner.contains(quote)).then_some(inner)
            });
            Some((index as u32 + 1, name, unquoted.unwrap_or(value)))
        })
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
            for rel in X11Startup::Xsession.login_scripts() {
                files.extend(home(rel));
            }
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
                    shell::Line::DefaultIfEmpty { name, value, line } => {
                        let value = match self.lookup(&name) {
                            Some(Some(current)) if !current.is_empty() => continue,
                            Some(_) => shell::evaluate(&value, &|n| self.lookup(n))
                                .map_or(Value::Unknown, Value::Set),
                            None => Value::Unknown,
                        };
                        let origin = Origin::file(Layer::Profile, path, Some(line));
                        self.set(&name, value, origin, false);
                    }
                    shell::Line::AppendIfMissing { name, dir, line } => {
                        let dir = shell::evaluate(&dir, &|n| self.lookup(n));
                        let value = match (self.lookup(&name), dir) {
                            (Some(None), _) => continue,
                            (Some(Some(current)), Some(dir)) => {
                                if current.is_empty()
                                    || current.ends_with(&dir)
                                    || current.contains(&format!("{dir}:"))
                                {
                                    continue;
                                }
                                Value::Set(format!("{current}:{dir}"))
                            }
                            _ => Value::Unknown,
                        };
                        let origin = Origin::file(Layer::Profile, path, Some(line));
                        self.set(&name, value, origin, true);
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
        // The defaults hold no `/usr/share/<session>`, so a fresh list
        // always gets it.
        if !current.contains(&data) {
            self.set(
                "XDG_DATA_DIRS",
                Value::Set(format!("{data}:{current}")),
                origin,
                !fresh,
            );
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
        if spec.user_units.is_none() {
            return;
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

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::super::SPECS;
    use super::*;
    use crate::registry::Context;
    use crate::rootfs::RootFs;
    use crate::testutil::TempTree;

    /// The inputs of the tree, with `home` as the run's home.
    fn read_inputs(tree: &TempTree, home: Option<&str>) -> Inputs {
        let mut cx = Context::new(RootFs::new(tree.root()).unwrap());
        cx.home = home.map(PathBuf::from);
        Inputs::read(&cx).unwrap()
    }

    /// A variable's value in a scope, `Some(None)` when it is not known.
    fn value<'a>(vars: &'a Vars, name: &str) -> Option<Option<&'a str>> {
        vars.get(name).map(|v| v.value.text())
    }

    /// A variable's origins as (layer, path, line).
    fn origins(vars: &Vars, name: &str) -> Vec<(Layer, Option<String>, Option<u32>)> {
        vars[name]
            .origin
            .iter()
            .map(|o| (o.layer, o.path.clone(), o.line))
            .collect()
    }

    fn file(layer: Layer, path: &str, line: Option<u32>) -> (Layer, Option<String>, Option<u32>) {
        (layer, Some(path.to_owned()), line)
    }

    fn builtin(layer: Layer) -> (Layer, Option<String>, Option<u32>) {
        (layer, None, None)
    }

    #[test]
    fn layers_and_values_read_as_words() {
        let words: Vec<&str> = [
            Layer::Systemd,
            Layer::EnvironmentD,
            Layer::DisplayManager,
            Layer::Pam,
            Layer::Profile,
            Layer::Xsession,
            Layer::Launcher,
            Layer::EnvFile,
            Layer::SessionScript,
        ]
        .into_iter()
        .map(Layer::as_str)
        .collect();
        assert_eq!(
            words,
            [
                "systemd",
                "environment.d",
                "display-manager",
                "pam",
                "profile",
                "xsession",
                "launcher",
                "env-file",
                "session-script"
            ]
        );
        assert!(Layer::Pam.is_builtin() && !Layer::Profile.is_builtin());
        assert_eq!(
            Origin::file(Layer::Pam, "/etc/environment", Some(3)).at(),
            Some(("/etc/environment", 3))
        );
        assert_eq!(Origin::builtin(Layer::Launcher).at(), None);
        assert_eq!(Value::Unknown.text(), None);
        let var = Var {
            value: Value::Set("x".into()),
            origin: Vec::new(),
        };
        assert_eq!(var.last(), None);
        assert_eq!(
            display_manager_path(PackageSystem::Rpm),
            "/usr/local/bin:/usr/bin"
        );
        assert_eq!(login_shell("/usr/bin/zsh"), Shell::Zsh);
        assert_eq!(login_shell("/usr/sbin/nologin"), Shell::None);
        assert_eq!(login_shell("/bin/false"), Shell::None);
        assert_eq!(login_shell("/bin/dash"), Shell::Sh);
        assert_eq!(login_shell("/bin/bash"), Shell::Bash);
    }

    /// A Debian-like tree with a user `u` whose login shell is `shell`.

    #[test]
    fn builtin_sway_reads_environment_d_at_the_window_manager() {
        let tree = debian("/bin/bash");
        tree.file(
            "/etc/environment",
            "XDG_CONFIG_DIRS=/etc/xdg\nTEST_VALUE=login\n",
        )
        .file(
            "/home/u/.config/environment.d/50-user.conf",
            "TEST_VALUE=envd\nXDG_CURRENT_DESKTOP=sway\n",
        )
        .file("/home/u/.config/regolith3/sway/env", "ONLY_IN_ENV_FILE=1\n");
        let spec = &super::super::BUILTIN_SPECS[1];
        let inputs = read_inputs(&tree, Some("/home/u"));
        for (release, desktop) in [
            (Builtin::V30, "sway"),
            (Builtin::V31, "Regolith-Wayland:GNOME:sway"),
        ] {
            let env = Environment::with_layout(&inputs, spec, &[], false, Some(release)).unwrap();
            assert_eq!(env.session, env.login);
            assert_eq!(value(&env.session, "TEST_VALUE"), Some(Some("login")));
            assert_eq!(value(&env.window_manager, "TEST_VALUE"), Some(Some("envd")));
            assert_eq!(
                value(&env.window_manager, "XDG_CURRENT_DESKTOP"),
                Some(Some(desktop))
            );
            assert_eq!(
                value(&env.session, "XDG_CONFIG_DIRS"),
                Some(Some("/etc/xdg"))
            );
            assert_eq!(env.env_file, None);
            assert!(!env.window_manager.contains_key("ONLY_IN_ENV_FILE"));
        }
    }
    fn debian(shell: &str) -> TempTree {
        let tree = TempTree::new();
        tree.file(
            "/etc/passwd",
            format!("root:x:0:0:root:/root:/bin/bash\nu:x:1000:1000:U:/home/u:{shell}\n"),
        )
        .dir("/etc/X11/Xsession.d")
        .dir("/home/u");
        tree
    }

    #[test]
    fn window_manager_exports_follow_settings_priority_after_the_unit_environment_file() {
        let tree = TempTree::new();
        let unit = "/home/user/.config/regolith3/i3/env";
        let weak = "/etc/weak/regolith3/i3/env";
        let strong = "/etc/strong/regolith3/i3/env";
        let user = "/home/user/settings/regolith3/i3/env";
        tree.file(
            "/home/user/.xsessionrc",
            "export XDG_CONFIG_DIRS=/etc/strong:/etc/weak\nexport XDG_CONFIG_HOME=/home/user/settings\n",
        )
        .dir("/etc/X11/Xsession.d")
        .file(unit, "GTK_THEME=unit\nUNIT_ONLY=kept\n")
        .file(weak, "GTK_THEME=weak\nADMIN_SETTING=weak\n")
        .file(strong, "GTK_THEME=strong\nADMIN_SETTING=strong\n")
        .file(
            user,
            b"# settings\nGTK_THEME='My Theme'\nLITERAL=\"$HOME/bin\"\nexport SKIPPED=1\nUID=42\nINVALID=\xff\n",
        );
        let inputs = read_inputs(&tree, Some("/home/user"));
        let env = Environment::build(&inputs, &SPECS[0], &[], true).unwrap();
        assert_eq!(env.session_value("GTK_THEME"), None);
        let wm = &env.window_manager;
        assert_eq!(value(wm, "UNIT_ONLY"), Some(Some("kept")));
        assert_eq!(value(wm, "ADMIN_SETTING"), Some(Some("strong")));
        assert_eq!(value(wm, "GTK_THEME"), Some(Some("My Theme")));
        assert_eq!(value(wm, "LITERAL"), Some(Some("$HOME/bin")));
        for name in ["SKIPPED", "UID", "INVALID"] {
            assert_eq!(value(wm, name), None, "{name}");
        }
        assert_eq!(
            origins(wm, "GTK_THEME"),
            [file(Layer::SessionScript, user, Some(2))]
        );
        assert_eq!(
            origins(wm, "ADMIN_SETTING"),
            [file(Layer::SessionScript, strong, Some(2))]
        );
        assert_eq!(
            origins(wm, "UNIT_ONLY"),
            [file(Layer::EnvFile, unit, Some(2))]
        );
    }

    #[test]
    fn the_x11_session_reads_pam_the_profiles_xsession_and_the_launcher() {
        let tree = debian("/bin/bash");
        tree.file("/etc/security/pam_env.conf", "EDITOR DEFAULT=vim\n")
            .file("/etc/environment", "LANG=C.UTF-8\n")
            .file("/home/u/.pam_environment", "VISUAL DEFAULT=@{HOME}/bin/ed\n")
            .file("/etc/environment.d/50-d.conf", "FROM_D=1\n")
            .file("/etc/profile", "export SYSTEM_PROFILE=1\n")
            .file("/etc/profile.d/a.sh", "A_SH=$HOME/a\n")
            .file("/etc/profile.d/.hidden.sh", "HIDDEN=1\n")
            .file("/etc/profile.d/notes.txt", "TXT=1\n")
            .file(
                "/home/u/.profile",
                "if [ -d \"$HOME/bin\" ] ; then\n    PATH=\"$HOME/bin:$PATH\"\nfi\nif [ -d \"$HOME/.local/bin\" ] ; then\n    PATH=\"$HOME/.local/bin:$PATH\"\nfi\nPATH=\"$HOME/tools:$PATH\"\nNOTIFY_SOCKET=/run/x\n",
            )
            .dir("/home/u/bin")
            .file("/home/u/.xsessionrc", "XDG_CONFIG_DIRS=/etc/custom\n")
            .file("/home/u/.config/regolith3/i3/env", "GTK_THEME=Adwaita\n");
        let inputs = read_inputs(&tree, Some("/home/u"));
        let desktops = ["Regolith".to_owned(), "GNOME".to_owned()];
        let env = Environment::build(&inputs, &SPECS[0], &desktops, true).unwrap();
        assert_eq!(
            env.profiles,
            [
                "/etc/profile",
                "/etc/profile.d/a.sh",
                "/home/u/.profile",
                "/etc/xprofile",
                "/home/u/.xprofile",
                "/home/u/.xsessionrc"
            ]
        );
        let session = env.scope(Scope::Session);
        assert_eq!(
            value(session, "PATH"),
            Some(Some(
                "/home/u/tools:/home/u/bin:/usr/local/bin:/usr/bin:/bin:/usr/games"
            ))
        );
        assert_eq!(
            origins(session, "PATH"),
            [
                builtin(Layer::DisplayManager),
                file(Layer::Profile, "/home/u/.profile", Some(2)),
                file(Layer::Profile, "/home/u/.profile", Some(7)),
            ]
        );
        assert_eq!(
            env.path(Scope::Session).unwrap(),
            [
                "/home/u/tools",
                "/home/u/bin",
                "/usr/local/bin",
                "/usr/bin",
                "/bin",
                "/usr/games"
            ]
        );
        assert_eq!(value(session, "EDITOR"), Some(Some("vim")));
        assert_eq!(
            origins(session, "EDITOR"),
            [file(Layer::Pam, "/etc/security/pam_env.conf", Some(1))]
        );
        assert_eq!(value(session, "LANG"), Some(Some("C.UTF-8")));
        // pam's own expansions are not followed.
        assert_eq!(value(session, "VISUAL"), Some(None));
        assert_eq!(value(session, "FROM_D"), Some(Some("1")));
        assert_eq!(
            origins(session, "FROM_D"),
            [file(
                Layer::EnvironmentD,
                "/etc/environment.d/50-d.conf",
                Some(1)
            )]
        );
        assert_eq!(value(session, "SYSTEM_PROFILE"), Some(Some("1")));
        assert_eq!(value(session, "A_SH"), Some(Some("/home/u/a")));
        assert_eq!(value(session, "HIDDEN"), None);
        assert_eq!(value(session, "USER"), Some(Some("u")));
        assert_eq!(origins(session, "USER"), [builtin(Layer::Systemd)]);
        assert_eq!(value(session, "XDG_SESSION_TYPE"), Some(Some("x11")));
        assert_eq!(
            value(session, "DESKTOP_SESSION"),
            Some(Some("regolith-x11"))
        );
        assert_eq!(
            value(session, "XDG_CURRENT_DESKTOP"),
            Some(Some("Regolith:GNOME"))
        );
        // The session leader keeps NOTIFY_SOCKET for itself.
        assert_eq!(value(&env.login, "NOTIFY_SOCKET"), Some(Some("/run/x")));
        assert_eq!(value(session, "NOTIFY_SOCKET"), None);
        // Xsession puts the session's own directories first.
        assert_eq!(
            value(session, "XDG_CONFIG_DIRS"),
            Some(Some("/etc/xdg/xdg-regolith-x11:/etc/custom"))
        );
        assert_eq!(
            origins(session, "XDG_CONFIG_DIRS"),
            [
                file(Layer::Profile, "/home/u/.xsessionrc", Some(1)),
                file(Layer::Xsession, XSESSION_XDG, None),
            ]
        );
        assert_eq!(
            value(session, "XDG_DATA_DIRS"),
            Some(Some(
                "/usr/share/regolith-x11:/usr/local/share/:/usr/share/"
            ))
        );
        // The environment file is the window manager's alone.
        assert_eq!(value(session, "GTK_THEME"), None);
        let wm = env.scope(Scope::WindowManager);
        assert_eq!(value(wm, "GTK_THEME"), Some(Some("Adwaita")));
        assert_eq!(
            origins(wm, "GTK_THEME"),
            [file(
                Layer::EnvFile,
                "/home/u/.config/regolith3/i3/env",
                Some(1)
            )]
        );
        assert_eq!(env.session_value("LANG"), Some("C.UTF-8"));
        assert_eq!(
            env.env_file.as_deref(),
            Some("/home/u/.config/regolith3/i3/env")
        );
        assert_eq!(env.base["SHELL"], "/bin/bash");
    }

    #[test]
    fn the_wayland_session_runs_the_launcher_then_the_login_shells_profiles() {
        let tree = debian("/usr/bin/zsh");
        tree.file("/home/u/.zshenv", "XDG_CURRENT_DESKTOP=\n")
            .file("/home/u/.zprofile", "PATH=$(echo /x):$PATH\n")
            .file("/home/u/.profile", "IGNORED=1\n")
            .file(
                "/home/u/.config/regolith3/sway/env",
                "_JAVA_AWT_WM_NONREPARENTING=\n",
            );
        let inputs = read_inputs(&tree, Some("/home/u"));
        let env = Environment::build(&inputs, &SPECS[1], &[], false).unwrap();
        assert_eq!(env.profiles, ["/home/u/.zshenv", "/home/u/.zprofile"]);
        let session = env.scope(Scope::Session);
        assert_eq!(value(session, "XDG_SESSION_TYPE"), Some(Some("wayland")));
        // The launcher set the default list first; ~/.zshenv emptied it.
        assert_eq!(value(session, "XDG_CURRENT_DESKTOP"), Some(Some("")));
        assert_eq!(
            value(session, "XDG_CONFIG_DIRS"),
            Some(Some("/etc/xdg/xdg-regolith-wayland:/etc/xdg"))
        );
        assert_eq!(
            origins(session, "XDG_CONFIG_DIRS"),
            [builtin(Layer::Launcher)]
        );
        // A command substitution: the value is not known.
        assert_eq!(value(session, "PATH"), Some(None));
        assert_eq!(env.path(Scope::Session), None);
        assert_eq!(value(session, "IGNORED"), None);
        // The session script sets the desktop list and the Java variable
        // the environment file left empty.
        let wm = env.scope(Scope::WindowManager);
        assert_eq!(
            value(wm, "XDG_CURRENT_DESKTOP"),
            Some(Some("Regolith-Wayland:GNOME:sway"))
        );
        assert_eq!(value(wm, "_JAVA_AWT_WM_NONREPARENTING"), Some(Some("1")));
        assert_eq!(
            origins(wm, "_JAVA_AWT_WM_NONREPARENTING"),
            [file(
                Layer::SessionScript,
                "/usr/bin/regolith-session-wayland",
                None
            )]
        );
    }

    #[test]
    fn a_java_setting_of_the_users_stays_and_no_path_means_no_entries() {
        let tree = debian("/usr/sbin/nologin");
        tree.file(
            "/home/u/.config/regolith3/sway/env",
            "_JAVA_AWT_WM_NONREPARENTING=0\n",
        );
        let inputs = read_inputs(&tree, Some("/home/u"));
        let env = Environment::build(&inputs, &SPECS[1], &[], false).unwrap();
        // nologin reads no profile.
        assert!(env.profiles.is_empty());
        assert_eq!(
            value(&env.window_manager, "_JAVA_AWT_WM_NONREPARENTING"),
            Some(Some("0"))
        );
        let mut env = env;
        env.session.remove("PATH");
        assert_eq!(env.path(Scope::Session), Some(Vec::new()));
    }

    #[test]
    fn profile_files_follow_the_login_shell_and_the_x11_startup() {
        // bash reads the first of its three profiles that is a file.
        let tree = debian("/bin/bash");
        tree.dir("/home/u/.bash_profile")
            .file("/home/u/.bash_login", "");
        let inputs = read_inputs(&tree, Some("/home/u"));
        assert_eq!(
            profile_files(&inputs, &SPECS[1]).unwrap(),
            ["/etc/profile", "/home/u/.bash_login"]
        );
        // sh: the system profiles and ~/.profile.
        let tree = debian("/bin/dash");
        tree.file("/etc/profile.d/z.sh", "");
        let inputs = read_inputs(&tree, Some("/home/u"));
        assert_eq!(
            profile_files(&inputs, &SPECS[1]).unwrap(),
            ["/etc/profile", "/etc/profile.d/z.sh", "/home/u/.profile"]
        );
        // Fedora's Xsession: the locale and ~/.profile, then the login
        // shell's profiles.
        let tree = TempTree::new();
        tree.file("/etc/passwd", "u:x:1000:1000:U:/home/u:/bin/bash\n")
            .file(XINITRC_COMMON, "")
            .file("/home/u/.bash_profile", "");
        let inputs = read_inputs(&tree, Some("/home/u"));
        assert_eq!(inputs.x11_startup, X11Startup::Xinit);
        assert_eq!(
            profile_files(&inputs, &SPECS[0]).unwrap(),
            [
                "/etc/profile.d/lang.sh",
                "/home/u/.profile",
                "/etc/profile",
                "/home/u/.bash_profile"
            ]
        );
    }

    /// A builder holding `vars`, each set by a profile.
    fn builder<'a>(
        base: &'a BTreeMap<String, String>,
        vars: &[(&str, Option<&str>)],
    ) -> Builder<'a> {
        let mut builder = Builder::new(base);
        for (name, value) in vars {
            let value = value.map_or(Value::Unknown, |v| Value::Set(v.to_owned()));
            builder.set(
                name,
                value,
                Origin::file(Layer::Profile, "/p", Some(1)),
                false,
            );
        }
        builder
    }

    #[test]
    fn xsession_puts_the_sessions_directories_first_when_it_can() {
        let base = BTreeMap::new();
        let xsession = |vars: &[(&str, Option<&str>)]| {
            let mut b = builder(&base, vars);
            b.xsession_dirs();
            (
                value(&b.vars, "XDG_CONFIG_DIRS").map(|v| v.map(str::to_owned)),
                value(&b.vars, "XDG_DATA_DIRS").map(|v| v.map(str::to_owned)),
            )
        };
        let set = |v: &str| Some(Some(v.to_owned()));
        // A session name that is not known: neither list is.
        assert_eq!(
            xsession(&[("DESKTOP_SESSION", None)]),
            (Some(None), Some(None))
        );
        // No session name: nothing changes.
        assert_eq!(xsession(&[("DESKTOP_SESSION", Some(""))]), (None, None));
        assert_eq!(xsession(&[]), (None, None));
        // GNOME's data directory is not added.
        assert_eq!(
            xsession(&[("DESKTOP_SESSION", Some("gnome"))]),
            (set("/etc/xdg/xdg-gnome:/etc/xdg"), None)
        );
        let s = ("DESKTOP_SESSION", Some("s"));
        assert_eq!(
            xsession(&[s, ("XDG_CONFIG_DIRS", None), ("XDG_DATA_DIRS", None)]),
            (Some(None), Some(None))
        );
        assert_eq!(
            xsession(&[
                s,
                ("XDG_CONFIG_DIRS", Some("")),
                ("XDG_DATA_DIRS", Some(""))
            ]),
            (
                set("/etc/xdg/xdg-s:/etc/xdg"),
                set("/usr/share/s:/usr/local/share/:/usr/share/")
            )
        );
        // Already listed: left as they are.
        assert_eq!(
            xsession(&[
                s,
                ("XDG_CONFIG_DIRS", Some("/etc/xdg/xdg-s:/etc/xdg")),
                ("XDG_DATA_DIRS", Some("/usr/share/s:/usr/share"))
            ]),
            (
                set("/etc/xdg/xdg-s:/etc/xdg"),
                set("/usr/share/s:/usr/share")
            )
        );
        let mut b = builder(&base, &[s, ("XDG_DATA_DIRS", Some("/opt/share"))]);
        b.xsession_dirs();
        assert_eq!(
            value(&b.vars, "XDG_DATA_DIRS"),
            Some(Some("/usr/share/s:/opt/share"))
        );
        assert_eq!(
            origins(&b.vars, "XDG_DATA_DIRS"),
            [
                file(Layer::Profile, "/p", Some(1)),
                file(Layer::Xsession, XSESSION_XDG, None)
            ]
        );
    }

    #[test]
    fn the_launcher_fills_in_the_desktop_list_and_its_config_directory() {
        let base = BTreeMap::new();
        let spec = &SPECS[0];
        let launch = |vars: &[(&str, Option<&str>)]| {
            let mut b = builder(&base, vars);
            b.launcher(spec);
            (
                value(&b.vars, "XDG_CURRENT_DESKTOP").map(|v| v.map(str::to_owned)),
                value(&b.vars, "XDG_CONFIG_DIRS").map(|v| v.map(str::to_owned)),
            )
        };
        let set = |v: &str| Some(Some(v.to_owned()));
        assert_eq!(
            launch(&[("XDG_CURRENT_DESKTOP", Some("")), ("XDG_CONFIG_DIRS", None)]),
            (set("Regolith:GNOME-Flashback:GNOME"), Some(None))
        );
        assert_eq!(
            launch(&[
                ("XDG_CURRENT_DESKTOP", None),
                ("XDG_CONFIG_DIRS", Some("/a:/etc/xdg/xdg-regolith-x11"))
            ]),
            (Some(None), set("/a:/etc/xdg/xdg-regolith-x11"))
        );
        assert_eq!(
            launch(&[
                ("XDG_CURRENT_DESKTOP", Some("X")),
                ("XDG_CONFIG_DIRS", Some("/etc/a"))
            ]),
            (set("X"), set("/etc/xdg/xdg-regolith-x11:/etc/a"))
        );
    }

    #[test]
    fn the_environment_file_is_read_as_systemd_reads_it() {
        let base = BTreeMap::new();
        let read = |bytes: &[u8]| {
            let mut b = Builder::new(&base);
            b.env_file("/e", bytes);
            b.vars
                .iter()
                .map(|(n, v)| (n.clone(), v.value.text().unwrap().to_owned()))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            read(b"A=1\nEMPTY=\n9BAD=x\nB=$A\n"),
            [
                ("A".to_owned(), "1".to_owned()),
                ("B".to_owned(), "$A".to_owned()),
                ("EMPTY".to_owned(), String::new()),
            ]
        );
        // A NUL byte, or a name or value that is not UTF-8: ignored whole.
        assert!(read(b"A=1\0\n").is_empty());
        assert!(read(b"A=\xff\n").is_empty());
        assert!(read(b"\xff=1\nB=2\n").is_empty());
    }

    #[test]
    fn profiles_extend_the_users_variables_and_skip_what_they_cannot_follow() {
        let tree = TempTree::new();
        tree.file(
            "/p",
            "if [ -d \"$HOME/bin\" ]; then\n  PATH=\"$HOME/bin:$PATH\"\nfi\nHOME=$HOME/x\n",
        );
        let without_home = read_inputs(&tree, None);
        let mut base = BTreeMap::new();
        base.insert("HOME".to_owned(), "/home/u".to_owned());
        let mut b = Builder::new(&base);
        b.read_profiles(&without_home, &["/p".to_owned(), "/missing".to_owned()])
            .unwrap();
        // No home: the stock block is passed over.
        assert_eq!(value(&b.vars, "PATH"), None);
        assert_eq!(value(&b.vars, "HOME"), Some(Some("/home/u/x")));
        assert_eq!(
            origins(&b.vars, "HOME"),
            [builtin(Layer::Systemd), file(Layer::Profile, "/p", Some(4))]
        );
        // A home without the directory: passed over too; with it and a
        // PATH that is not known, PATH is not known either.
        tree.dir("/home/u");
        let with_home = read_inputs(&tree, Some("/home/u"));
        let mut b = Builder::new(&base);
        b.read_profiles(&with_home, &["/p".to_owned()]).unwrap();
        assert_eq!(value(&b.vars, "PATH"), None);
        tree.dir("/home/u/bin");
        let mut b = builder(&base, &[("PATH", None)]);
        b.read_profiles(&with_home, &["/p".to_owned()]).unwrap();
        assert_eq!(value(&b.vars, "PATH"), Some(None));
    }

    #[test]
    fn without_a_user_or_a_home_only_the_system_counts() {
        // Fedora's X11 start, no passwd entry, no home: bash, whose
        // per-user profiles are not there to look for.
        let tree = TempTree::new();
        tree.file(XINITRC_COMMON, "")
            .file("/etc/profile", "SYS=1\n")
            .dir("/home/u");
        let env = Environment::build(&read_inputs(&tree, None), &SPECS[0], &[], false).unwrap();
        assert_eq!(env.profiles, ["/etc/profile.d/lang.sh", "/etc/profile"]);
        assert!(env.base.is_empty());
        assert_eq!(env.env_file, None);
        let session = env.scope(Scope::Session);
        assert_eq!(value(session, "SYS"), Some(Some("1")));
        // No Xsession snippet on this start: the launcher's directory only.
        assert_eq!(value(session, "XDG_DATA_DIRS"), None);
        assert_eq!(
            value(session, "XDG_CONFIG_DIRS"),
            Some(Some("/etc/xdg/xdg-regolith-x11:/etc/xdg"))
        );
        // A home and no user: HOME is the home's; no environment file.
        let env = Environment::build(&read_inputs(&tree, Some("/home/u")), &SPECS[0], &[], false)
            .unwrap();
        assert_eq!(
            env.base,
            BTreeMap::from([("HOME".to_owned(), "/home/u".to_owned())])
        );
        assert_eq!(
            env.env_file.as_deref(),
            Some("/home/u/.config/regolith3/i3/env")
        );
        assert_eq!(value(&env.window_manager, "GTK_THEME"), None);
    }
}
