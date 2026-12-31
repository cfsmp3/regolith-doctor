//! How each Regolith session is put together, from files alone: its
//! environment in layers with the origin of every value, the programs it
//! starts, the applications it lists, the portal backends it uses, who
//! takes its notifications, and what crashed.
//!
//! - [`envfile`]: systemd's environment file syntax and `$` expansion;
//!   [`envd`]: systemd's `environment.d` generator.
//! - [`pam`]: `/etc/environment` and pam_env's `NAME DEFAULT=…` files.
//! - [`shell`]: the few shell profile lines the doctor follows.
//! - [`env`]: the layers of a session's environment and its two scopes.
//! - [`desktop`]: desktop entries as GLib reads them; [`autostart`] and
//!   [`apps`]: what a session starts and lists.
//! - [`dm`]: the display manager: which one starts, which sessions its
//!   login screen offers and which one it starts for the user.
//! - [`portal`]: portal configuration search and backend choice.
//! - [`dbus`]: D-Bus service files; [`notify`]: who can own the
//!   notification name; [`apport`]: Debian's and Ubuntu's crash reports;
//!   [`coredump`]: systemd-coredump's records in the journal;
//!   [`abrt`]: Fedora's crash reports.
//! - [`programs`]: finding a program on a `PATH` inside the root, and the
//!   programs window manager partials start.
//! - [`terminal`]: which terminal each launch path (Super+Enter, ilia, a
//!   `Terminal=true` application) ends at, through xdg-terminal-exec's
//!   lists, the `x-terminal-emulator` alternative and `TERMINAL`.
//!
//! Nothing here runs a program or asks a live session anything.

pub mod abrt;
pub mod apport;
pub mod apps;
pub mod autostart;
pub mod coredump;
pub mod dbus;
pub mod desktop;
pub mod dex;
pub mod dm;
pub mod env;
pub mod envd;
pub mod envfile;
pub mod mimeapps;
pub mod notification_chain;
pub mod notify;
pub mod pam;
pub mod portal;
pub mod programs;
pub mod settings;
pub mod shell;
pub mod terminal;

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::OnceLock;

use crate::finding::Session;
use crate::registry::Context;
use crate::rootfs::{FileKind, FsError, RootFs};
use crate::version::Version;
use crate::{dpkg, installed};

/// Whether a session runs on X11 or Wayland.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionType {
    /// The X11 session.
    X11,
    /// The Wayland session.
    Wayland,
}

/// The two releases that launched gnome-session in builtin mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Builtin {
    /// The layout before session package version 1.0.
    V30,
    /// The layout from session package version 1.0.
    V31,
}

impl Builtin {
    /// The name shown by the session command.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::V30 => "builtin-3.0",
            Self::V31 => "builtin-3.1",
        }
    }
}

/// The systemd files used by a session started through the user manager.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UserUnits {
    /// The unit that runs the window manager.
    pub unit: &'static str,
    /// The target the unit belongs to.
    pub target: &'static str,
    /// The drop-in that makes gnome-session's target want the session.
    pub session_dropin: &'static str,
}

/// What the doctor knows about one Regolith session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Spec {
    /// The session.
    pub session: Session,
    /// X11 or Wayland.
    pub kind: SessionType,
    /// The package whose installation makes the session exist.
    pub package: &'static str,
    /// The session's name: the session file's base name.
    pub name: &'static str,
    /// The display manager's session file.
    pub session_file: &'static str,
    /// The desktop list the launcher uses when the session file names none.
    pub default_desktops: &'static [&'static str],
    /// The launcher the session file runs.
    pub launcher: &'static str,
    /// The user units, absent in the builtin layout.
    pub user_units: Option<UserUnits>,
    /// gnome-session's session file.
    pub gnome_session_file: &'static str,
    /// The window manager's program.
    pub wm: &'static str,
    /// The window manager's system configuration.
    pub wm_config: &'static str,
    /// The script that starts the window manager.
    pub session_script: &'static str,
    /// The session's environment file, relative to the home.
    pub env_file: &'static str,
    /// The session's own XDG configuration directory.
    pub xdg_dir: &'static str,
}

/// The two Regolith sessions, X11 first.
pub const SPECS: [Spec; 2] = [
    Spec {
        session: Session::I3,
        kind: SessionType::X11,
        package: "regolith-session-flashback",
        name: "regolith-x11",
        session_file: "/usr/share/xsessions/regolith-x11.desktop",
        default_desktops: &["Regolith", "GNOME-Flashback", "GNOME"],
        launcher: "/usr/bin/regolith-session-x11-launch",
        user_units: Some(UserUnits {
            unit: "regolith-x11.service",
            target: "regolith-x11.target",
            session_dropin: "gnome-session@regolith-x11.target.d/session.conf",
        }),
        gnome_session_file: "/usr/share/gnome-session/sessions/regolith-x11.session",
        wm: "i3",
        wm_config: "/etc/regolith/i3/config",
        session_script: "/usr/bin/regolith-session-x11",
        env_file: ".config/regolith3/i3/env",
        xdg_dir: "/etc/xdg/xdg-regolith-x11",
    },
    Spec {
        session: Session::Sway,
        kind: SessionType::Wayland,
        package: "regolith-session-sway",
        name: "regolith-wayland",
        session_file: "/usr/share/wayland-sessions/regolith-wayland.desktop",
        default_desktops: &["Regolith-Wayland", "GNOME", "sway"],
        launcher: "/usr/bin/regolith-session-wayland-launch",
        user_units: Some(UserUnits {
            unit: "regolith-wayland.service",
            target: "regolith-wayland.target",
            session_dropin: "gnome-session@regolith-wayland.target.d/session.conf",
        }),
        gnome_session_file: "/usr/share/gnome-session/sessions/regolith-wayland.session",
        wm: "sway",
        wm_config: "/etc/regolith/sway/config",
        session_script: "/usr/bin/regolith-session-wayland",
        env_file: ".config/regolith3/sway/env",
        xdg_dir: "/etc/xdg/xdg-regolith-wayland",
    },
];

const BUILTIN_SPECS: [Spec; 2] = [
    Spec {
        name: "regolith",
        session_file: "/usr/share/xsessions/regolith.desktop",
        launcher: "/usr/bin/regolith-session",
        user_units: None,
        gnome_session_file: "/usr/share/gnome-session/sessions/regolith.session",
        session_script: "/usr/bin/regolith-session-init",
        ..SPECS[0]
    },
    Spec {
        name: "regolith-sway",
        session_file: "/usr/share/wayland-sessions/regolith-sway.desktop",
        launcher: "/usr/bin/gnome-session",
        user_units: None,
        wm: "sway-regolith",
        ..SPECS[1]
    },
];

impl Spec {
    /// The X11 init script from the builtin-session layout.
    pub const BUILTIN_X11_INIT: &str = BUILTIN_SPECS[0].session_script;

    /// The spec of a session.
    pub fn of(session: Session) -> Option<&'static Spec> {
        SPECS.iter().find(|s| s.session == session)
    }

    /// Looks for the builtin launch signature where the newer file is absent.
    pub(crate) fn builtin(&self, fs: &RootFs) -> Result<Option<&'static Spec>, FsError> {
        let old = match self.kind {
            SessionType::X11 => &BUILTIN_SPECS[0],
            SessionType::Wayland => &BUILTIN_SPECS[1],
        };
        if fs.exists(self.session_file)? {
            return Ok(None);
        }
        let Some(bytes) = fs.read(old.session_file)? else {
            return Ok(None);
        };
        let Some(exec) = desktop::KeyFile::parse(&bytes).string("Exec") else {
            return Ok(None);
        };
        let matches = match self.kind {
            SessionType::X11 => exec == old.launcher,
            SessionType::Wayland => desktop::runs_gnome_wayland(&exec),
        };
        Ok(matches.then_some(old))
    }
}

/// An entry of the root's `/etc/passwd`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct User {
    /// Login name.
    pub name: String,
    /// Numeric user ID, when the passwd entry provides one.
    pub uid: Option<u32>,
    /// Home directory.
    pub home: String,
    /// Login shell; may be empty.
    pub shell: String,
}

/// Reads `/etc/passwd` inside the root.
pub fn read_passwd(fs: &RootFs) -> Result<Vec<User>, FsError> {
    let text = fs.read_to_string("/etc/passwd")?.unwrap_or_default();
    Ok(text
        .lines()
        .filter_map(|line| {
            let fields: Vec<&str> = line.split(':').collect();
            (fields.len() >= 7 && !fields[0].is_empty()).then(|| User {
                name: fields[0].to_owned(),
                uid: fields[2].parse().ok(),
                home: fields[5].to_owned(),
                shell: fields[6].to_owned(),
            })
        })
        .collect())
}

/// A local account's numeric identity and groups.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Account {
    /// The account's user ID.
    pub uid: u32,
    /// Primary and supplementary groups.
    pub gids: Vec<u32>,
}

impl Account {
    /// Look up a local account by its login name.
    pub fn named(fs: &RootFs, name: &str) -> Result<Option<Self>, FsError> {
        Self::read(fs, |login, _| login == name)
    }

    /// Look up a local account by its numeric user ID.
    pub fn with_uid(fs: &RootFs, uid: u32) -> Result<Option<Self>, FsError> {
        Self::read(fs, |_, candidate| candidate == uid)
    }

    fn read(fs: &RootFs, matches: impl Fn(&str, u32) -> bool) -> Result<Option<Self>, FsError> {
        let passwd = fs.read_to_string("/etc/passwd")?.unwrap_or_default();
        let Some((name, uid, gid)) = passwd.lines().find_map(|line| {
            let fields: Vec<&str> = line.split(':').collect();
            if fields.len() < 7 {
                return None;
            }
            let uid = fields[2].parse().ok()?;
            if !matches(fields[0], uid) {
                return None;
            }
            Some((fields[0], uid, fields[3].parse().ok()?))
        }) else {
            return Ok(None);
        };
        let mut gids = vec![gid];
        let group = fs.read_to_string("/etc/group")?.unwrap_or_default();
        for (_, gid, members) in groups(&group) {
            if members.split(',').any(|member| member == name) {
                gids.push(gid);
            }
        }
        Ok(Some(Self { uid, gids }))
    }
}

/// Read the name, numeric ID and member list of each valid group entry.
pub fn groups(text: &str) -> impl Iterator<Item = (&str, u32, &str)> {
    text.lines().filter_map(|line| {
        let mut fields = line.split(':');
        let name = fields.next()?;
        fields.next()?;
        let gid = fields.next()?.parse().ok()?;
        Some((name, gid, fields.next()?))
    })
}

/// The script that starts an X11 session, which decides the profiles it
/// reads and what it adds to the XDG directory lists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum X11Startup {
    /// Debian's and Ubuntu's Xsession with its `/etc/X11/Xsession.d`
    /// snippets.
    Xsession,
    /// Fedora's `/etc/X11/xinit/Xsession`, which GDM runs as
    /// `/etc/gdm/Xsession`: `xinitrc-common`, then the session through
    /// the user's login shell.
    Xinit,
}

impl X11Startup {
    /// Fedora's when there is no `/etc/X11/Xsession.d` directory and
    /// `/etc/X11/xinit/xinitrc-common` exists; Debian's otherwise.
    pub fn of(fs: &RootFs) -> Result<X11Startup, FsError> {
        Ok(Self::detect(fs)?.unwrap_or(Self::Xsession))
    }

    /// The startup family identified by its files, if either is present.
    pub fn detect(fs: &RootFs) -> Result<Option<Self>, FsError> {
        Ok(if fs.kind("/etc/X11/Xsession.d")? == FileKind::Dir {
            Some(Self::Xsession)
        } else if fs.exists(env::XINITRC_COMMON)? {
            Some(Self::Xinit)
        } else {
            None
        })
    }

    /// The X11 login scripts of the home, relative to it, that the
    /// family's session start sources, in order: Debian's Xsession and the
    /// display managers' session scripts read `~/.xprofile` and
    /// `~/.xsessionrc`; Fedora's `xinitrc-common` reads neither (its
    /// `~/.profile` is a profile, read through [`env::profile_files`]).
    pub fn login_scripts(self) -> &'static [&'static str] {
        match self {
            Self::Xsession => &[".xprofile", ".xsessionrc"],
            Self::Xinit => &[],
        }
    }

    /// The login scripts of the root's family ([`X11Startup::of`]), whose
    /// first-column lines the checks judge as commands run at an X11
    /// login.
    pub fn login_scripts_of(fs: &RootFs) -> Result<&'static [&'static str], FsError> {
        Ok(Self::of(fs)?.login_scripts())
    }
}

/// The user and the system as the session model sees them.
#[derive(Debug, Clone)]
pub struct Inputs {
    /// The tree.
    pub fs: RootFs,
    /// The home directory, a path inside the root without a trailing `/`
    /// (`/` stays `/`); `None` when there is none.
    pub home: Option<String>,
    /// The user's passwd entry: the one named by `--user`, else the first
    /// whose home directory is the home.
    pub user: Option<User>,
    /// The UID from the named account, or from the account with this home.
    pub user_uid: Option<u32>,
    /// The package database ([`installed::read_database`]).
    pub packages: Vec<dpkg::Package>,
    /// Installed packages and their versions.
    pub installed: BTreeMap<String, String>,
    /// The root's package system, which tells the display manager's
    /// built-in `PATH`.
    pub system: installed::PackageSystem,
    /// How the X11 session starts.
    pub x11_startup: X11Startup,
    /// The startup family proved by files on disk.
    pub x11_family: Option<X11Startup>,
    /// Every path an installed package's file list holds, and the package.
    owners: OnceLock<BTreeMap<String, String>>,
    /// The installed gnome-session's autostart generation, read once.
    autostart_generation: OnceLock<autostart::Generation>,
    /// The GSettings model autostart conditions read, loaded once.
    autostart_settings: OnceLock<crate::gsettings::Settings>,
}

impl Inputs {
    /// Reads what every session needs.
    pub fn read(cx: &Context) -> Result<Inputs, FsError> {
        let home = cx.home.as_deref().and_then(Path::to_str).map(|h| {
            let trimmed = h.trim_end_matches('/');
            if trimmed.is_empty() {
                "/".to_owned()
            } else {
                trimmed.to_owned()
            }
        });
        let users = read_passwd(&cx.fs)?;
        let user_uid = cx
            .user
            .as_ref()
            .and_then(|name| users.iter().find(|u| &u.name == name))
            .and_then(|u| u.uid)
            .or_else(|| {
                let home = home.as_deref()?;
                users.iter().find(|u| u.home == home).and_then(|u| u.uid)
            });
        let user = match &cx.user {
            Some(name) => users.iter().find(|u| &u.name == name).cloned(),
            None => home.as_ref().and_then(|home| {
                users
                    .iter()
                    .find(|u| {
                        let h = u.home.trim_end_matches('/');
                        h == home || (h.is_empty() && home == "/")
                    })
                    .cloned()
            }),
        };
        let packages = installed::read_database(&cx.fs)?.unwrap_or_default();
        let system = installed::PackageSystem::of(&cx.fs)?;
        let x11_family = X11Startup::detect(&cx.fs)?;
        let x11_startup = x11_family.unwrap_or(X11Startup::Xsession);
        let installed = packages
            .iter()
            .filter(|p| p.is_installed())
            .map(|p| (p.name.clone(), p.version.clone().unwrap_or_default()))
            .collect();
        Ok(Inputs {
            fs: cx.fs.clone(),
            home,
            user,
            user_uid,
            packages,
            installed,
            system,
            x11_startup,
            x11_family,
            owners: OnceLock::new(),
            autostart_generation: OnceLock::new(),
            autostart_settings: OnceLock::new(),
        })
    }

    /// Whether a package is installed.
    pub fn is_installed(&self, package: &str) -> bool {
        self.installed.contains_key(package)
    }

    /// The builtin spec when the installed package and launcher match it.
    fn builtin_spec(&self, spec: &Spec) -> Result<Option<&'static Spec>, FsError> {
        if self.system == installed::PackageSystem::Dpkg && self.is_installed(spec.package) {
            spec.builtin(&self.fs)
        } else {
            Ok(None)
        }
    }

    /// The sessions whose package is installed, X11 first.
    pub fn sessions(&self) -> Vec<&'static Spec> {
        SPECS
            .iter()
            .filter(|s| self.is_installed(s.package))
            .collect()
    }

    /// A path inside the home; `None` without a home.
    pub fn in_home(&self, rel: &str) -> Option<String> {
        self.home.as_deref().map(|home| join(home, rel))
    }

    /// The login shell: the passwd entry's, or `/bin/bash` without one.
    pub fn shell(&self) -> String {
        self.user
            .as_ref()
            .map_or_else(|| "/bin/bash".to_owned(), |u| u.shell.clone())
    }

    /// Every path an installed package's file list holds, with the first
    /// package (in status-file order) that lists it.
    fn owners(&self) -> Result<&BTreeMap<String, String>, FsError> {
        if let Some(owners) = self.owners.get() {
            return Ok(owners);
        }
        let mut owners = BTreeMap::new();
        let set = installed::InstalledSet::new(&self.packages);
        for package in set.packages() {
            for file in dpkg::read_file_list(&self.fs, package.stanza)?.unwrap_or_default() {
                owners
                    .entry(file)
                    .or_insert_with(|| package.name().to_owned());
            }
        }
        Ok(self.owners.get_or_init(|| owners))
    }

    /// The installed package whose file list holds `path`, if any.
    pub fn owner(&self, path: &str) -> Result<Option<String>, FsError> {
        Ok(self.owners()?.get(path).cloned())
    }

    /// The installed package that ships a program called `name` in one of
    /// the usual directories, if any.
    pub fn program_owner(&self, name: &str) -> Result<Option<String>, FsError> {
        for dir in ["/usr/bin", "/bin", "/usr/sbin", "/sbin", "/usr/local/bin"] {
            if let Some(owner) = self.owner(&format!("{dir}/{name}"))? {
                return Ok(Some(owner));
            }
        }
        Ok(None)
    }
}

/// `dir` and `rel` joined with exactly one `/`.
pub fn join(dir: &str, rel: &str) -> String {
    let rel = rel.trim_start_matches('/');
    if dir.ends_with('/') {
        format!("{dir}{rel}")
    } else {
        format!("{dir}/{rel}")
    }
}

/// A path with repeated and trailing `/` removed (`/` stays `/`).
pub fn tidy(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for part in path.split('/').filter(|p| !p.is_empty()) {
        out.push('/');
        out.push_str(part);
    }
    if out.is_empty() {
        out.push('/');
    }
    out
}

/// The entries of a colon-separated directory list that are absolute
/// paths, tidied, in order.
pub fn dir_list(value: &str) -> Vec<String> {
    value
        .split(':')
        .filter(|e| e.starts_with('/'))
        .map(tidy)
        .collect()
}

/// The `XDG_DATA_DIRS` default.
pub const DEFAULT_DATA_DIRS: &str = "/usr/local/share/:/usr/share/";
/// The `XDG_CONFIG_DIRS` default.
pub const DEFAULT_CONFIG_DIRS: &str = "/etc/xdg";

/// Everything the model works out for one session.
#[derive(Debug, Clone)]
pub struct SessionModel {
    /// The session.
    pub spec: &'static Spec,
    /// The builtin release, when this session uses that layout.
    pub builtin: Option<Builtin>,
    /// The desktop list, in order.
    pub desktops: Vec<String>,
    /// Where the list comes from: the session file's `DesktopNames` key,
    /// or `None` for the launcher's built-in list.
    pub desktops_from: Option<(String, u32)>,
    /// The environment.
    pub env: env::Environment,
}

impl SessionModel {
    /// Works out a session's desktop list and environment.
    pub fn build(inputs: &Inputs, spec: &'static Spec) -> Result<SessionModel, FsError> {
        let spec = inputs.builtin_spec(spec)?.unwrap_or(spec);
        let (desktops, desktops_from) = desktop_list(&inputs.fs, spec)?;
        let builtin = spec.user_units.is_none().then(|| {
            let before_1 = inputs
                .installed
                .get(spec.package)
                .and_then(|v| Version::parse(v).ok())
                .is_some_and(|v| v < Version::parse("1.0").expect("valid version"));
            if before_1 { Builtin::V30 } else { Builtin::V31 }
        });
        let env = env::Environment::with_layout(
            inputs,
            spec,
            &desktops,
            desktops_from.is_some(),
            builtin,
        )?;
        Ok(SessionModel {
            spec,
            builtin,
            desktops,
            desktops_from,
            env,
        })
    }

    /// Every session that exists, X11 first.
    pub fn all(inputs: &Inputs) -> Result<Vec<SessionModel>, FsError> {
        inputs
            .sessions()
            .into_iter()
            .map(|spec| SessionModel::build(inputs, spec))
            .collect()
    }

    /// The directories of a variable that holds a directory list, in the
    /// session scope, or of its default when it is unset or empty.
    pub fn session_dirs(&self, name: &str, default: &str) -> Vec<String> {
        let value = self.env.session_value(name).filter(|v| !v.is_empty());
        dir_list(value.unwrap_or(default))
    }

    /// As [`SessionModel::session_dirs`], but `None` when a line the
    /// doctor cannot follow sets the variable: then any directory may be
    /// in it.
    pub fn known_session_dirs(&self, name: &str, default: &str) -> Option<Vec<String>> {
        match self.env.scope(env::Scope::Session).get(name) {
            Some(var) if var.value == env::Value::Unknown => None,
            _ => Some(self.session_dirs(name, default)),
        }
    }

    /// The session scope's `PATH` entries; `None` when its value is not
    /// known.
    pub fn session_path(&self) -> Option<Vec<String>> {
        self.env.path(env::Scope::Session)
    }

    /// The session's config home, or the user's default when unset.
    pub fn config_home(&self, inputs: &Inputs) -> Option<String> {
        self.env
            .session_value("XDG_CONFIG_HOME")
            .filter(|path| path.starts_with('/'))
            .map(str::to_owned)
            .or_else(|| inputs.in_home(".config"))
    }

    /// The window manager scope's `PATH` entries; `None` when its value
    /// is not known.
    pub fn wm_path(&self) -> Option<Vec<String>> {
        self.env.path(env::Scope::WindowManager)
    }
}

/// A desktop list and the `{path, line}` of the key it comes from.
type DesktopList = (Vec<String>, Option<(String, u32)>);

/// A session's desktop list and where it comes from.
fn desktop_list(fs: &RootFs, spec: &Spec) -> Result<DesktopList, FsError> {
    if let Some(bytes) = fs.read(spec.session_file)? {
        let file = desktop::KeyFile::parse(&bytes);
        if let Some(entry) = file.get("DesktopNames") {
            let list = desktop::string_list(&entry.value);
            return Ok((list, Some((spec.session_file.to_owned(), entry.line))));
        }
    }
    Ok((
        spec.default_desktops
            .iter()
            .map(|d| (*d).to_owned())
            .collect(),
        None,
    ))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn paths_join_and_tidy() {
        assert_eq!(join("/home/user", ".config"), "/home/user/.config");
        assert_eq!(join("/", ".config"), "/.config");
        assert_eq!(tidy("/usr/local/share//x/"), "/usr/local/share/x");
        assert_eq!(tidy("//"), "/");
        assert_eq!(
            dir_list("/usr/share/regolith-x11:/usr/local/share/:rel::/usr/share/"),
            ["/usr/share/regolith-x11", "/usr/local/share", "/usr/share"]
        );
    }

    #[test]
    fn passwd_entries() {
        let tree = crate::testutil::TempTree::new();
        tree.file(
            "/etc/passwd",
            "root:x:0:0:root:/root:/bin/bash\nbroken\nuser:x:1000:1000:U:/home/user:/usr/bin/zsh\n",
        );
        let fs = RootFs::new(tree.root()).unwrap();
        let users = read_passwd(&fs).unwrap();
        assert_eq!(users.len(), 2);
        assert_eq!(users[1].shell, "/usr/bin/zsh");
    }

    #[test]
    fn fedoras_x11_start_up_reads_the_login_shells_profiles() {
        use crate::testutil::TempTree;
        let tree = TempTree::new();
        tree.file("/etc/os-release", "ID=fedora\nVERSION_ID=44\n")
            .file("/etc/passwd", "user:x:1000:1000:U:/home/user:/bin/bash\n")
            .file(env::XINITRC_COMMON, "#!/bin/sh\n")
            .file("/etc/profile.d/lang.sh", "")
            .file("/etc/profile.d/vte.sh", "")
            .file("/etc/profile.d/.hidden.sh", "")
            .file("/etc/profile.d/csh.local", "")
            .file("/home/user/.bash_profile", "");
        let fs = RootFs::new(tree.root()).unwrap();
        assert_eq!(X11Startup::of(&fs).unwrap(), X11Startup::Xinit);
        assert!(X11Startup::Xinit.login_scripts().is_empty());
        assert!(X11Startup::login_scripts_of(&fs).unwrap().is_empty());
        let mut cx = Context::new(fs.clone());
        cx.home = Some("/home/user/".into());
        let inputs = Inputs::read(&cx).unwrap();
        assert_eq!(inputs.x11_startup, X11Startup::Xinit);
        assert_eq!(inputs.system, installed::PackageSystem::Rpm);
        // xinitrc-common sources the locale and ~/.profile; Xsession then
        // runs the session through bash as a login shell.
        let x11 = SPECS.iter().find(|s| s.kind == SessionType::X11).unwrap();
        assert_eq!(
            env::profile_files(&inputs, x11).unwrap(),
            [
                "/etc/profile.d/lang.sh",
                "/home/user/.profile",
                "/etc/profile",
                "/etc/profile.d/lang.sh",
                "/etc/profile.d/vte.sh",
                "/home/user/.bash_profile",
            ]
        );
        // A Debian layout next to it (an Xsession.d directory) wins.
        tree.dir("/etc/X11/Xsession.d");
        assert_eq!(X11Startup::of(&fs).unwrap(), X11Startup::Xsession);
        let scripts = [".xprofile", ".xsessionrc"];
        assert_eq!(X11Startup::Xsession.login_scripts(), scripts);
        assert_eq!(X11Startup::login_scripts_of(&fs).unwrap(), scripts);
        std::fs::remove_dir(tree.path("/etc/X11/Xsession.d")).unwrap();
        std::fs::remove_file(tree.path(env::XINITRC_COMMON)).unwrap();
        assert_eq!(X11Startup::of(&fs).unwrap(), X11Startup::Xsession);
        assert_eq!(
            env::display_manager_path(installed::PackageSystem::Rpm),
            "/usr/local/bin:/usr/bin"
        );
    }

    #[test]
    fn builtin_layout_needs_the_older_launch_signature() {
        let tree = crate::testutil::TempTree::new();
        let fs = RootFs::new(tree.root()).unwrap();
        let [x11, wayland] = &SPECS;
        let [old_x11, old_wayland] = &BUILTIN_SPECS;
        for entry in [
            "[Desktop Entry]\nName=Regolith\n",
            "[Desktop Entry]\nExec=/usr/bin/regolith-session --debug\n",
        ] {
            tree.file(old_x11.session_file, entry);
            assert_eq!(x11.builtin(&fs).unwrap(), None);
        }
        tree.file(
            old_x11.session_file,
            "[Desktop Entry]\nExec=/usr/bin/regolith-session\n",
        )
        .file(
            old_wayland.session_file,
            "[Desktop Entry]\nExec=gnome-session --builtin --session=regolith\n",
        );
        assert_eq!(wayland.builtin(&fs).unwrap(), None);
        tree.file(
            old_wayland.session_file,
            "[Desktop Entry]\nExec=gnome-session --builtin --session=regolith-wayland\n",
        );
        assert_eq!(x11.builtin(&fs).unwrap(), Some(old_x11));
        assert_eq!(wayland.builtin(&fs).unwrap(), Some(old_wayland));

        for spec in &SPECS {
            tree.file(spec.session_file, "[Desktop Entry]\nName=Regolith\n");
            assert_eq!(spec.builtin(&fs).unwrap(), None);
        }
    }

    #[test]
    fn builtin_layout_uses_the_installed_dpkg_session_version() {
        let tree = sway_tree();
        let sway = &SPECS[1];
        tree.file(
            BUILTIN_SPECS[1].session_file,
            "[Desktop Entry]\nExec=/usr/bin/gnome-session --builtin --session=regolith-wayland\n",
        );
        let status = "/var/lib/dpkg/status";
        let model =
            || SessionModel::build(&read_inputs(&tree, Some("/home/u"), None), sway).unwrap();
        for (version, release, name) in [
            ("0.9.6-1regolith-jammy", Builtin::V30, "builtin-3.0"),
            ("1.0.5-1regolith-jammy", Builtin::V31, "builtin-3.1"),
        ] {
            tree.file(status, format!("Package: regolith-session-sway\nStatus: install ok installed\nArchitecture: all\nVersion: {version}\n"));
            let model = model();
            assert_eq!(model.builtin, Some(release));
            assert_eq!(release.as_str(), name);
            assert_eq!(model.spec, &BUILTIN_SPECS[1]);
        }

        tree.file("/etc/os-release", "ID=fedora\n");
        assert_eq!(model().builtin, None);
        assert_eq!(model().spec, sway);

        tree.file("/etc/os-release", "ID=ubuntu\n")
            .file(status, "Package: regolith-session-sway\nStatus: deinstall ok config-files\nArchitecture: all\nConfig-Version: 1.0.5-1regolith-jammy\n");
        assert_eq!(model().builtin, None);
        assert_eq!(model().spec, sway);
    }

    /// A Debian tree with the sway session installed, its package listing
    /// `/usr/bin/sway`, and a user `u`.
    pub(crate) fn sway_tree() -> crate::testutil::TempTree {
        let tree = crate::testutil::TempTree::new();
        tree.file(
            "/etc/passwd",
            "root:x:0:0:root:/:/bin/bash\nu:x:1000:1000:U:/home/u:/bin/bash\n",
        )
        .file(
            "/var/lib/dpkg/status",
            "Package: regolith-session-sway\nStatus: install ok installed\nArchitecture: all\nVersion: 1.0\n\nPackage: regolith-session-flashback\nStatus: deinstall ok config-files\nArchitecture: all\nVersion: 1.0\n\n",
        )
        .file(
            "/var/lib/dpkg/info/regolith-session-sway.list",
            "/usr\n/usr/bin\n/usr/bin/sway\n",
        )
        .dir("/home/u");
        tree
    }

    pub(crate) fn read_inputs(
        tree: &crate::testutil::TempTree,
        home: Option<&str>,
        user: Option<&str>,
    ) -> Inputs {
        let mut cx = Context::new(RootFs::new(tree.root()).unwrap());
        cx.home = home.map(std::path::PathBuf::from);
        cx.user = user.map(str::to_owned);
        Inputs::read(&cx).unwrap()
    }

    #[test]
    fn inputs_know_the_installed_sessions_and_who_ships_a_program() {
        let tree = sway_tree();
        let inputs = read_inputs(&tree, Some("/home/u/"), None);
        assert_eq!(inputs.home.as_deref(), Some("/home/u"));
        assert_eq!(inputs.user.as_ref().map(|u| u.name.as_str()), Some("u"));
        assert!(inputs.is_installed("regolith-session-sway"));
        assert!(!inputs.is_installed("regolith-session-flashback"));
        assert_eq!(inputs.installed["regolith-session-sway"], "1.0");
        let sessions: Vec<Session> = inputs.sessions().iter().map(|s| s.session).collect();
        assert_eq!(sessions, [Session::Sway]);
        assert_eq!(
            inputs.program_owner("sway").unwrap().as_deref(),
            Some("regolith-session-sway")
        );
        assert_eq!(inputs.program_owner("i3").unwrap(), None);
        assert_eq!(
            inputs.owner("/usr/bin/sway").unwrap().as_deref(),
            Some("regolith-session-sway")
        );
        assert_eq!(Spec::of(Session::I3).map(|s| s.name), Some("regolith-x11"));
        // The home `/` is root's; `--user` names the user whatever the home.
        let root = read_inputs(&tree, Some("/"), None);
        assert_eq!(root.home.as_deref(), Some("/"));
        assert_eq!(root.user.as_ref().map(|u| u.name.as_str()), Some("root"));
        let named = read_inputs(&tree, None, Some("u"));
        assert_eq!(named.home, None);
        assert_eq!(named.user.map(|u| u.home), Some("/home/u".to_owned()));
        assert!(read_inputs(&tree, None, Some("nobody")).user.is_none());
    }

    #[test]
    fn a_session_model_takes_its_desktops_from_the_session_file() {
        let tree = sway_tree();
        tree.file(
            "/usr/share/wayland-sessions/regolith-wayland.desktop",
            "[Desktop Entry]\nName=Regolith\nDesktopNames=Regolith-Wayland;sway;\n",
        )
        .file("/home/u/.profile", "XDG_DATA_DIRS=$(dirs)\n")
        .file("/home/u/.config/regolith3/sway/env", "XDG_CONFIG_HOME=\n");
        let inputs = read_inputs(&tree, Some("/home/u"), None);
        let models = SessionModel::all(&inputs).unwrap();
        assert_eq!(models.len(), 1);
        let model = &models[0];
        assert_eq!(model.desktops, ["Regolith-Wayland", "sway"]);
        assert_eq!(
            model.desktops_from,
            Some((
                "/usr/share/wayland-sessions/regolith-wayland.desktop".to_owned(),
                3
            ))
        );
        // A list that is not known, an empty one and an unset one.
        assert_eq!(
            model.known_session_dirs("XDG_DATA_DIRS", DEFAULT_DATA_DIRS),
            None
        );
        assert_eq!(
            model.known_session_dirs("XDG_STATE_DIRS", DEFAULT_DATA_DIRS),
            Some(vec!["/usr/local/share".to_owned(), "/usr/share".to_owned()])
        );
        assert_eq!(
            model.session_dirs("XDG_CONFIG_DIRS", DEFAULT_CONFIG_DIRS),
            ["/etc/xdg/xdg-regolith-wayland", "/etc/xdg"]
        );
        assert!(
            model
                .session_path()
                .unwrap()
                .contains(&"/usr/bin".to_owned())
        );
        assert_eq!(model.wm_path(), model.session_path());
        // Without a session file, or without the key in it, the
        // launcher's list is used.
        let x11 = SessionModel::build(&inputs, &SPECS[0]).unwrap();
        assert_eq!(x11.desktops, ["Regolith", "GNOME-Flashback", "GNOME"]);
        assert_eq!(x11.desktops_from, None);
        tree.file(
            "/usr/share/xsessions/regolith-x11.desktop",
            "[Desktop Entry]\nName=R\n",
        );
        let x11 = SessionModel::build(&inputs, &SPECS[0]).unwrap();
        assert_eq!(x11.desktops_from, None);
    }
}

#[cfg(test)]
mod startup_family_tests {
    use super::*;
    use crate::testutil::TempTree;

    #[test]
    fn startup_markers_identify_the_family_in_order() {
        let tree = TempTree::new();
        let fs = RootFs::new(tree.root()).unwrap();
        assert_eq!(X11Startup::detect(&fs).unwrap(), None);
        assert_eq!(X11Startup::of(&fs).unwrap(), X11Startup::Xsession);
        tree.file(env::XINITRC_COMMON, "");
        assert_eq!(X11Startup::detect(&fs).unwrap(), Some(X11Startup::Xinit));
        tree.dir("/etc/X11/Xsession.d");
        assert_eq!(X11Startup::detect(&fs).unwrap(), Some(X11Startup::Xsession));
    }
}
