//! The display manager on Debian and Ubuntu, from files alone: which one
//! systemd starts, which sessions its login screen offers, and which
//! session it starts for a user.
//!
//! - **Which one starts.** systemd starts `display-manager.service`, which
//!   on Debian and Ubuntu is the link [`LINK`]. The link is followed inside
//!   the root (a relative target from the link's directory; `/lib` as the
//!   root's own alias of `/usr/lib`), and the base name of the program on
//!   the unit's first `ExecStart=` line tells the display manager: `gdm3`
//!   or `gdm` is GDM, `lightdm` is LightDM, anything else another one.
//!   gdm3's and lightdm's maintainer scripts point the link at the unit
//!   [`CHOSEN`] names at every `configure`.
//! - **GDM** ([`Gdm`]): the installed `gdm3` package's version tells the
//!   build (a version holding `ubuntu` is Ubuntu's: `/etc/gdm3/custom.conf`
//!   and the `ubuntu` fallback; any other is Debian's:
//!   `/etc/gdm3/daemon.conf`) and the generation (46/48, or 49 and later).
//!   A setting comes from `/run/gdm3/custom.conf`, then the configuration
//!   file, then the built-in default. 46/48 offer the enabled session
//!   types, the preferred one first; 49 and later always offer Wayland, and
//!   X11 when `XorgEnable` is true and an X server is installed. Session
//!   files are looked up by name through the directories of the offered
//!   types; one with `Hidden=true` or a `TryExec` not found on GDM's `PATH`
//!   is no session. Without a remembered session GDM falls back to
//!   `ubuntu` (Ubuntu's build), then `gnome`, then the first session name
//!   in byte order.
//! - **LightDM** ([`LightDm`]): `lightdm.conf.d/*.conf` of
//!   `/usr/share/lightdm`, `/usr/local/share/lightdm`, `/etc/xdg/lightdm`
//!   and `/etc/lightdm`, each directory in name order, then
//!   `/etc/lightdm/lightdm.conf`; a later value of a key wins, a file that
//!   is no key file is skipped. `[SeatDefaults]` is `[Seat:*]`, and every
//!   `[Seat:GLOB]` whose glob matches `seat0` overrides it. The session
//!   list is every entry of the `sessions-directory` folders with a `Name`,
//!   without `NoDisplay` or `Hidden`, whose `TryExec` resolves.
//! - **The user's remembered session** ([`Accounts`], [`dmrc`]):
//!   AccountsService's `[User]` keys, `~/.dmrc` and LightDM's cache.
//! - **slick-greeter** ([`slick_greeter_choice`]): the remembered session or
//!   `user-session` when its session file exists, else the first name of
//!   its built-in list that has a session file.
//!
//! Nothing here runs a program or asks a running display manager.

use std::collections::BTreeMap;
use std::io::ErrorKind;

use super::desktop::{KeyFile, unescape};
use super::programs::{self, Resolution};
use super::{join, tidy};
use crate::gsettings::keyfile;
use crate::rootfs::{FileKind, FsError, RootFs};
use crate::version::Version;

/// The link systemd starts the display manager through.
pub const LINK: &str = "/etc/systemd/system/display-manager.service";

/// The file naming the chosen display manager's program.
pub const CHOSEN: &str = "/etc/X11/default-display-manager";

/// The display manager packages whose presence makes a missing link matter.
pub const PACKAGES: [&str; 3] = ["gdm3", "lightdm", "sddm"];

/// Where systemd, and so GDM, looks for a program: the systemd manager's
/// own `PATH`.
pub const SYSTEMD_PATH: [&str; 4] = ["/usr/local/sbin", "/usr/local/bin", "/usr/sbin", "/usr/bin"];

/// The Regolith sessions' names.
pub const REGOLITH_SESSIONS: [&str; 2] = ["regolith-x11", "regolith-wayland"];

/// Whether a session name is one of Regolith's.
pub fn is_regolith(name: &str) -> bool {
    REGOLITH_SESSIONS.contains(&name)
}

/// A display manager, told by the program its unit starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// GDM (`gdm3` or `gdm`).
    Gdm,
    /// LightDM (`lightdm`).
    LightDm,
    /// Any other program (SDDM, say).
    Other,
}

/// What `display-manager.service` leads to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Starter {
    /// There is no link.
    NoLink,
    /// The link points at `/dev/null`.
    Masked {
        /// The target as stored.
        target: String,
    },
    /// The link leads to no unit file.
    Dangling {
        /// The target as stored.
        target: String,
    },
    /// The link leads to a unit file.
    Unit {
        /// The target as stored; `None` when the path is a regular file.
        target: Option<String>,
        /// The unit the link selects: its target's base name.
        name: String,
        /// The unit file it ends at, a path inside the root.
        path: String,
        /// The program of the first `ExecStart=` line, and that line.
        program: Option<(String, u32)>,
        /// Whether that program exists.
        present: bool,
        /// The display manager the program is.
        kind: Kind,
    },
}

impl Starter {
    /// Reads where the link leads.
    pub fn read(fs: &RootFs) -> Result<Starter, FsError> {
        let target = fs
            .link_target(LINK)?
            .map(|t| t.to_string_lossy().into_owned());
        let Some(target) = target else {
            if fs.kind(LINK)? != FileKind::File {
                return Ok(Starter::NoLink);
            }
            return Self::unit(
                fs,
                None,
                "display-manager.service".to_owned(),
                LINK.to_owned(),
            );
        };
        let absolute = lexical(&if target.starts_with('/') {
            target.clone()
        } else {
            join("/etc/systemd/system", &target)
        });
        if absolute == "/dev/null" {
            return Ok(Starter::Masked { target });
        }
        let name = absolute.rsplit('/').next().unwrap_or_default().to_owned();
        let mut end = fs
            .canonical(LINK)?
            .map(|p| p.to_string_lossy().into_owned());
        if end.as_deref() == Some("/dev/null") {
            return Ok(Starter::Masked { target });
        }
        if end.is_none() || fs.kind(LINK)? != FileKind::File {
            end = None;
            if let Some(rest) = absolute.strip_prefix("/lib/") {
                let aliased = format!("/usr/lib/{rest}");
                if fs.kind(&aliased)? == FileKind::File {
                    end = fs
                        .canonical(&aliased)?
                        .map(|p| p.to_string_lossy().into_owned());
                }
            }
        }
        match end {
            Some(path) => Self::unit(fs, Some(target), name, path),
            None => Ok(Starter::Dangling { target }),
        }
    }

    fn unit(
        fs: &RootFs,
        target: Option<String>,
        name: String,
        path: String,
    ) -> Result<Starter, FsError> {
        let program = exec_start(fs, &path)?;
        let (present, kind) = match &program {
            Some((program, _)) => {
                let search: Vec<String> = SYSTEMD_PATH.iter().map(|d| (*d).to_owned()).collect();
                let present = programs::resolve(fs, program, Some(&search))?.may_exist();
                let base = program.rsplit('/').next().unwrap_or_default();
                let kind = match base {
                    "gdm3" | "gdm" => Kind::Gdm,
                    "lightdm" => Kind::LightDm,
                    _ => Kind::Other,
                };
                (present, kind)
            }
            None => (false, Kind::Other),
        };
        Ok(Starter::Unit {
            target,
            name,
            path,
            program,
            present,
            kind,
        })
    }

    /// The display manager that starts: a unit whose program exists.
    pub fn kind(&self) -> Option<Kind> {
        match self {
            Starter::Unit {
                present: true,
                kind,
                ..
            } => Some(*kind),
            _ => None,
        }
    }
}

/// A path with `.` and `..` components worked out lexically.
fn lexical(path: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    tidy(&format!("/{}", parts.join("/")))
}

/// A unit's first `ExecStart=` program and its line.
fn exec_start(fs: &RootFs, unit: &str) -> Result<Option<(String, u32)>, FsError> {
    let text = fs.read_to_string(unit)?.unwrap_or_default();
    Ok(text.lines().enumerate().find_map(|(i, line)| {
        let value = line.trim().strip_prefix("ExecStart=")?;
        let value = value.trim_start_matches(['-', '@', ':', '+', '!']);
        let program = value.split_whitespace().next()?;
        Some((program.to_owned(), i as u32 + 1))
    }))
}

/// The unit [`CHOSEN`] makes the maintainer scripts select: its first
/// line's base name with `.service`, and that line's text.
pub fn chosen_unit(fs: &RootFs) -> Result<Option<String>, FsError> {
    let Some(text) = fs.read_to_string(CHOSEN)? else {
        return Ok(None);
    };
    let first = text.lines().next().unwrap_or_default().trim();
    let base = first.rsplit('/').next().unwrap_or_default();
    if base.is_empty() {
        return Ok(None);
    }
    Ok(Some(format!("{base}.service")))
}

/// A key's value and the file and line that set it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Assignment {
    /// The value, blanks around it removed.
    pub value: String,
    /// The file, a path inside the root.
    pub path: String,
    /// The 1-based line.
    pub line: u32,
}

/// A key file's groups, or `None` when it is missing or no key file.
fn key_file(fs: &RootFs, path: &str) -> Result<Option<keyfile::Groups>, FsError> {
    let Some(bytes) = fs.read(path)? else {
        return Ok(None);
    };
    let Ok(text) = std::str::from_utf8(&bytes) else {
        return Ok(None);
    };
    Ok(keyfile::parse(text))
}

/// A GDM boolean: `true` in any case or `1`; anything else is false.
pub fn gdm_boolean(value: &str) -> bool {
    let value = value.trim();
    value.eq_ignore_ascii_case("true") || value == "1"
}

/// Session types as GDM names them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum SessionKind {
    /// Wayland sessions.
    Wayland,
    /// X11 sessions.
    X11,
}

/// Why GDM does not offer a session type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Disabled {
    /// A key set to false, at this assignment.
    Key(String, Assignment),
    /// The server program it needs is not installed.
    Program(&'static str),
}

/// The session types GDM offers, in order, and why the others are off;
/// `None` for a `PreferredDisplayServer` outside the doctor's model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Types {
    /// The offered types, the preferred one first.
    pub offered: Vec<SessionKind>,
    /// Why each type that is not offered is off.
    pub disabled: BTreeMap<SessionKind, Disabled>,
}

/// The runtime file that boot-time rules write.
pub const GDM_RUNTIME: &str = "/run/gdm3/custom.conf";
/// Ubuntu's GDM configuration file.
pub const GDM_UBUNTU_CONFIG: &str = "/etc/gdm3/custom.conf";
/// Debian's GDM configuration file.
pub const GDM_DEBIAN_CONFIG: &str = "/etc/gdm3/daemon.conf";

/// The X11 session directories GDM searches, in order.
pub const GDM_X11_DIRS: [&str; 6] = [
    "/usr/local/share/xsessions",
    "/usr/share/xsessions",
    "/etc/X11/sessions",
    "/etc/dm/Sessions",
    "/usr/share/gdm/BuiltInSessions",
    "/usr/share/xsessions",
];

/// The Wayland session directories GDM 46 to 49 search, in order; GDM 50
/// looks in [`GDM_GREETER_WAYLAND`] first.
pub const GDM_WAYLAND_DIRS: [&str; 3] = [
    "/usr/local/share/wayland-sessions",
    "/usr/share/wayland-sessions",
    "/usr/share/wayland-sessions",
];

/// GDM 50's greeter session directory.
pub const GDM_GREETER_WAYLAND: &str = "/usr/share/gdm/greeter/wayland-sessions";

/// A session file as a display manager judges it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionFile {
    /// Its path inside the root.
    pub path: String,
    /// Whether it reads as a key file with a `[Desktop Entry]` group.
    pub valid: bool,
    /// Its `Name`, if set.
    pub name: Option<String>,
    /// The line of `Hidden` when it is true.
    pub hidden: Option<u32>,
    /// The line of `NoDisplay` when it is true.
    pub no_display: Option<u32>,
    /// Its `TryExec` program and line, if set.
    pub try_exec: Option<(String, u32)>,
}

impl SessionFile {
    /// Reads a session file; `None` when it is not a regular file.
    pub fn read(fs: &RootFs, path: &str) -> Result<Option<SessionFile>, FsError> {
        let Some(bytes) = fs.read(path)? else {
            return Ok(None);
        };
        let keys = KeyFile::parse(&bytes);
        let line_if_true = |key: &str| {
            keys.boolean(key)
                .filter(|b| *b)
                .and_then(|_| keys.get(key).map(|e| e.line))
        };
        let try_exec = keys.get("TryExec").and_then(|e| {
            let value = unescape(&e.value).trim().to_owned();
            (!value.is_empty()).then_some((value, e.line))
        });
        Ok(Some(SessionFile {
            path: path.to_owned(),
            valid: keys.valid && keys.first_group.is_some(),
            name: keys.string("Name").filter(|n| !n.trim().is_empty()),
            hidden: line_if_true("Hidden"),
            no_display: line_if_true("NoDisplay"),
            try_exec,
        }))
    }

    /// Whether its `TryExec`, if any, resolves on `path`.
    pub fn try_exec_resolves(&self, fs: &RootFs, path: &[String]) -> Result<bool, FsError> {
        match &self.try_exec {
            None => Ok(true),
            Some((program, _)) => {
                Ok(programs::resolve(fs, program, Some(path))? != Resolution::Missing)
            }
        }
    }
}

/// GDM as one installed build configures it.
#[derive(Debug, Clone)]
pub struct Gdm {
    /// The installed `gdm3` version.
    pub version: String,
    /// Whether it is Ubuntu's build.
    pub ubuntu: bool,
    /// The upstream major version.
    pub major: u32,
    /// The configuration file the build reads.
    pub config: &'static str,
    /// The runtime file's groups, if it is a key file.
    runtime: Option<keyfile::Groups>,
    /// The configuration file's groups, if it is a key file.
    file: Option<keyfile::Groups>,
}

impl Gdm {
    /// GDM as the installed `gdm3` package builds it; `None` without one or
    /// with a version whose major cannot be read.
    pub fn read(fs: &RootFs, installed: &BTreeMap<String, String>) -> Result<Option<Gdm>, FsError> {
        let Some(version) = installed.get("gdm3") else {
            return Ok(None);
        };
        let upstream = version.split_once(':').map_or(version.as_str(), |(_, r)| r);
        let digits: String = upstream.chars().take_while(char::is_ascii_digit).collect();
        let Ok(major) = digits.parse::<u32>() else {
            return Ok(None);
        };
        let ubuntu = version.contains("ubuntu");
        let config = if ubuntu {
            GDM_UBUNTU_CONFIG
        } else {
            GDM_DEBIAN_CONFIG
        };
        Ok(Some(Gdm {
            version: version.clone(),
            ubuntu,
            major,
            config,
            runtime: key_file(fs, GDM_RUNTIME)?,
            file: key_file(fs, config)?,
        }))
    }

    /// Whether this is GDM 49 or later.
    pub fn modern(&self) -> bool {
        self.major >= 49
    }

    /// The assignment in force of a `[daemon]` key: the runtime file's, else
    /// the configuration file's; `None` when neither sets it.
    pub fn assignment(&self, key: &str) -> Option<Assignment> {
        [(GDM_RUNTIME, &self.runtime), (self.config, &self.file)]
            .into_iter()
            .find_map(|(path, groups)| {
                let entry = groups.as_ref()?.get("daemon")?.get(key)?;
                Some(Assignment {
                    value: entry.value.trim().to_owned(),
                    path: path.to_owned(),
                    line: entry.line,
                })
            })
    }

    /// A boolean `[daemon]` key (default true) and the assignment that sets
    /// it.
    fn boolean(&self, key: &str) -> (bool, Option<Assignment>) {
        match self.assignment(key) {
            Some(a) => (gdm_boolean(&a.value), Some(a)),
            None => (true, None),
        }
    }

    /// The session types the login screen offers.
    pub fn types(&self, fs: &RootFs) -> Result<Option<Types>, FsError> {
        let executable = |path: &str| -> Result<bool, FsError> {
            Ok(programs::executable(fs, path)?.unwrap_or(false))
        };
        let (xorg, xorg_at) = self.boolean("XorgEnable");
        let mut disabled = BTreeMap::new();
        if self.modern() {
            let mut offered = vec![SessionKind::Wayland];
            if !xorg {
                disabled.insert(
                    SessionKind::X11,
                    Disabled::Key("XorgEnable".to_owned(), xorg_at.expect("false is set")),
                );
            } else if executable("/usr/bin/Xorg")? || executable("/usr/bin/X")? {
                offered.push(SessionKind::X11);
            } else {
                disabled.insert(SessionKind::X11, Disabled::Program("/usr/bin/Xorg"));
            }
            return Ok(Some(Types { offered, disabled }));
        }
        let (wayland, wayland_at) = self.boolean("WaylandEnable");
        let preferred = if wayland && !xorg {
            Some(SessionKind::Wayland)
        } else if !wayland && !xorg {
            None
        } else {
            let server = self.assignment("PreferredDisplayServer");
            match server.as_ref().map_or("wayland", |a| a.value.as_str()) {
                "wayland" if wayland => Some(SessionKind::Wayland),
                "wayland" => Some(SessionKind::X11),
                "xorg" if xorg => Some(SessionKind::X11),
                "xorg" => Some(SessionKind::Wayland),
                _ => return Ok(None),
            }
        };
        let wayland_on = if !wayland {
            disabled.insert(
                SessionKind::Wayland,
                Disabled::Key(
                    "WaylandEnable".to_owned(),
                    wayland_at.expect("false is set"),
                ),
            );
            false
        } else if executable("/usr/bin/Xwayland")? {
            true
        } else {
            disabled.insert(SessionKind::Wayland, Disabled::Program("/usr/bin/Xwayland"));
            false
        };
        let xorg_on = if !xorg {
            disabled.insert(
                SessionKind::X11,
                Disabled::Key("XorgEnable".to_owned(), xorg_at.expect("false is set")),
            );
            false
        } else if executable("/usr/bin/Xorg")? {
            true
        } else {
            disabled.insert(SessionKind::X11, Disabled::Program("/usr/bin/Xorg"));
            false
        };
        let mut offered = Vec::new();
        if let Some(preferred) = preferred {
            let other = match preferred {
                SessionKind::Wayland => SessionKind::X11,
                SessionKind::X11 => SessionKind::Wayland,
            };
            for kind in [preferred, other] {
                let on = match kind {
                    SessionKind::Wayland => wayland_on,
                    SessionKind::X11 => xorg_on,
                };
                if on {
                    offered.push(kind);
                }
            }
        }
        Ok(Some(Types { offered, disabled }))
    }

    /// The directories GDM looks for session files in, for the offered
    /// types in order.
    pub fn session_dirs(&self, offered: &[SessionKind]) -> Vec<&'static str> {
        let mut dirs = Vec::new();
        for kind in offered {
            match kind {
                SessionKind::X11 => dirs.extend(GDM_X11_DIRS),
                SessionKind::Wayland => {
                    if self.major >= 50 {
                        dirs.push(GDM_GREETER_WAYLAND);
                    }
                    dirs.extend(GDM_WAYLAND_DIRS);
                }
            }
        }
        dirs
    }

    /// The first session file of that name GDM finds through `dirs`.
    pub fn find(fs: &RootFs, dirs: &[&str], name: &str) -> Result<Option<SessionFile>, FsError> {
        for dir in dirs {
            if let Some(file) = SessionFile::read(fs, &join(dir, &format!("{name}.desktop")))? {
                if file.valid {
                    return Ok(Some(file));
                }
            }
        }
        Ok(None)
    }

    /// Whether GDM takes a found file as a session: not `Hidden`, and its
    /// `TryExec` on the systemd manager's `PATH`.
    pub fn is_session(fs: &RootFs, file: &SessionFile) -> Result<bool, FsError> {
        let search: Vec<String> = SYSTEMD_PATH.iter().map(|d| (*d).to_owned()).collect();
        Ok(file.hidden.is_none() && file.try_exec_resolves(fs, &search)?)
    }

    /// The session file GDM starts for a name, if that name is a session.
    pub fn session(fs: &RootFs, dirs: &[&str], name: &str) -> Result<Option<SessionFile>, FsError> {
        match Self::find(fs, dirs, name)? {
            Some(file) if Self::is_session(fs, &file)? => Ok(Some(file)),
            _ => Ok(None),
        }
    }

    /// The session GDM falls back to without a usable remembered one:
    /// `ubuntu` on Ubuntu's build, then `gnome`, then the session name that
    /// sorts first.
    pub fn fallback(&self, fs: &RootFs, dirs: &[&str]) -> Result<Option<SessionFile>, FsError> {
        let named: &[&str] = if self.ubuntu {
            &["ubuntu", "gnome"]
        } else {
            &["gnome"]
        };
        for name in named {
            if let Some(file) = Self::session(fs, dirs, name)? {
                return Ok(Some(file));
            }
        }
        let mut names: Vec<String> = Vec::new();
        for dir in dirs {
            for entry in fs.read_dir(dir)? {
                if let Some(name) = entry.strip_suffix(".desktop") {
                    if !name.is_empty() && !names.iter().any(|n| n == name) {
                        names.push(name.to_owned());
                    }
                }
            }
        }
        names.sort_unstable();
        for name in names {
            if let Some(file) = Self::session(fs, dirs, &name)? {
                return Ok(Some(file));
            }
        }
        Ok(None)
    }
}

/// The LightDM configuration directories, in reading order.
pub const LIGHTDM_DIRS: [&str; 4] = [
    "/usr/share/lightdm/lightdm.conf.d",
    "/usr/local/share/lightdm/lightdm.conf.d",
    "/etc/xdg/lightdm/lightdm.conf.d",
    "/etc/lightdm/lightdm.conf.d",
];

/// LightDM's main configuration file, read last.
pub const LIGHTDM_CONF: &str = "/etc/lightdm/lightdm.conf";

/// LightDM's built-in `user-session`.
pub const LIGHTDM_DEFAULT_SESSION: &str = "lightdm-xsession";

/// LightDM's built-in `sessions-directory`.
pub const LIGHTDM_DEFAULT_SESSIONS_DIRECTORY: &str =
    "/usr/share/lightdm/sessions:/usr/share/xsessions:/usr/share/wayland-sessions";

/// LightDM's configuration, layered.
#[derive(Debug, Clone, Default)]
pub struct LightDm {
    /// Every group with its keys' last assignments.
    groups: BTreeMap<String, BTreeMap<String, Assignment>>,
    /// The groups in the order they first appear.
    order: Vec<String>,
}

impl LightDm {
    /// Reads and layers every configuration file.
    pub fn read(fs: &RootFs) -> Result<LightDm, FsError> {
        let mut files: Vec<String> = Vec::new();
        for dir in LIGHTDM_DIRS {
            for name in fs.read_dir(dir)? {
                if name.ends_with(".conf") {
                    files.push(join(dir, &name));
                }
            }
        }
        files.push(LIGHTDM_CONF.to_owned());
        let mut config = LightDm::default();
        for path in files {
            let Some(bytes) = fs.read(&path)? else {
                continue;
            };
            let Ok(text) = std::str::from_utf8(&bytes) else {
                continue;
            };
            let Some(groups) = keyfile::parse(text) else {
                continue;
            };
            for name in group_order(text) {
                let group = if name == "SeatDefaults" {
                    "Seat:*".to_owned()
                } else {
                    name.clone()
                };
                if !config.order.contains(&group) {
                    config.order.push(group.clone());
                }
                let target = config.groups.entry(group).or_default();
                for (key, entry) in groups.get(&name).into_iter().flatten() {
                    if keyfile::is_localized(key) {
                        continue;
                    }
                    let candidate = Assignment {
                        value: entry.value.trim().to_owned(),
                        path: path.clone(),
                        line: entry.line,
                    };
                    // `[SeatDefaults]` and `[Seat:*]` in one file: the later
                    // line wins.
                    match target.get(key) {
                        Some(old) if old.path == path && old.line > entry.line => {}
                        _ => {
                            target.insert(key.clone(), candidate);
                        }
                    }
                }
            }
        }
        Ok(config)
    }

    /// A key of seat `seat0`: `[Seat:*]`, overridden by each `[Seat:GLOB]`
    /// group whose glob matches `seat0`, in the order the groups appear.
    pub fn seat(&self, key: &str) -> Option<&Assignment> {
        let mut found = self.groups.get("Seat:*").and_then(|g| g.get(key));
        for group in &self.order {
            let Some(glob) = group.strip_prefix("Seat:") else {
                continue;
            };
            if group == "Seat:*" || !glob_match(glob, "seat0") {
                continue;
            }
            if let Some(a) = self.groups.get(group).and_then(|g| g.get(key)) {
                found = Some(a);
            }
        }
        found
    }

    /// A key of the `[LightDM]` group.
    pub fn daemon(&self, key: &str) -> Option<&Assignment> {
        self.groups.get("LightDM").and_then(|g| g.get(key))
    }

    /// The effective `user-session` and its assignment (`None` for the
    /// built-in default).
    pub fn user_session(&self) -> (String, Option<&Assignment>) {
        match self.seat("user-session").filter(|a| !a.value.is_empty()) {
            Some(a) => (a.value.clone(), Some(a)),
            None => (LIGHTDM_DEFAULT_SESSION.to_owned(), None),
        }
    }

    /// The effective `sessions-directory` entries and their assignment.
    pub fn sessions_directory(&self) -> (Vec<String>, Option<&Assignment>) {
        match self.daemon("sessions-directory") {
            Some(a) => (
                a.value
                    .split(':')
                    .filter(|d| d.starts_with('/'))
                    .map(tidy)
                    .collect(),
                Some(a),
            ),
            None => (
                LIGHTDM_DEFAULT_SESSIONS_DIRECTORY
                    .split(':')
                    .map(str::to_owned)
                    .collect(),
                None,
            ),
        }
    }

    /// The effective `greeter-session`.
    pub fn greeter(&self) -> Option<&Assignment> {
        self.seat("greeter-session")
    }

    /// The session files named `name` in the `sessions-directory` folders,
    /// in folder order.
    pub fn candidates(&self, fs: &RootFs, name: &str) -> Result<Vec<SessionFile>, FsError> {
        let mut out = Vec::new();
        for dir in self.sessions_directory().0 {
            if let Some(file) = SessionFile::read(fs, &join(&dir, &format!("{name}.desktop")))? {
                out.push(file);
            }
        }
        Ok(out)
    }

    /// Whether a greeter lists a session file: it has a `Name`, neither
    /// `NoDisplay` nor `Hidden`, and its `TryExec` resolves on the
    /// greeter's `PATH`.
    pub fn listed(fs: &RootFs, file: &SessionFile, path: &[String]) -> Result<bool, FsError> {
        Ok(file.valid
            && file.name.is_some()
            && file.hidden.is_none()
            && file.no_display.is_none()
            && file.try_exec_resolves(fs, path)?)
    }

    /// The file the daemon starts for a session name: the first of that
    /// name in folder order, `Hidden` and `TryExec` not consulted.
    pub fn daemon_session(&self, fs: &RootFs, name: &str) -> Result<Option<SessionFile>, FsError> {
        Ok(self.candidates(fs, name)?.into_iter().find(|f| f.valid))
    }
}

/// The names of a key file's groups in the order they first appear.
fn group_order(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for raw in text.split('\n') {
        let line = raw
            .strip_suffix('\r')
            .unwrap_or(raw)
            .trim_start_matches(|c: char| c.is_ascii_whitespace());
        let Some(rest) = line.strip_prefix('[') else {
            continue;
        };
        if let Some(close) = rest.find(']') {
            let name = rest[..close].to_owned();
            if !out.contains(&name) {
                out.push(name);
            }
        }
    }
    out
}

/// GLib's simple glob match: `*` is any run, `?` any one character.
pub fn glob_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0, 0);
    let (mut star, mut mark) = (None, 0);
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            mark = ti;
            pi += 1;
        } else if let Some(s) = star {
            pi = s + 1;
            mark += 1;
            ti = mark;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

/// slick-greeter's built-in session list with the version each name
/// appeared in.
pub const SLICK_GREETER_LIST: [(&str, &str); 23] = [
    ("cinnamon", "0"),
    ("mate", "0"),
    ("xfce", "0"),
    ("plasma", "0"),
    ("kde-plasma", "0"),
    ("kde", "0"),
    ("budgie-desktop", "0"),
    ("gnome", "0"),
    ("LXDE", "0"),
    ("lxqt", "0"),
    ("pekwm", "0"),
    ("pantheon", "0"),
    ("i3", "0"),
    ("sway", "2.2.0"),
    ("enlightenment", "0"),
    ("deepin", "0"),
    ("openbox", "0"),
    ("awesome", "0"),
    ("gnome-xorg", "0"),
    ("ubuntu-xorg", "0"),
    ("fynedesk", "0"),
    ("icewm", "2.0.9"),
    ("jwm", "2.0.9"),
];

/// How slick-greeter settles on a session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SlickChoice {
    /// The name it was given has a session file.
    Given(String),
    /// The name it was given has none: the first name of its list that
    /// has one, and that file.
    Listed(String, String),
    /// Neither.
    Nothing,
}

/// slick-greeter's choice for a name, with the installed version's list.
pub fn slick_greeter_choice(
    fs: &RootFs,
    version: &str,
    name: &str,
) -> Result<SlickChoice, FsError> {
    let exists = |dir: &str, name: &str| -> Result<Option<String>, FsError> {
        let path = join(dir, &format!("{name}.desktop"));
        Ok((fs.kind(&path)? == FileKind::File).then_some(path))
    };
    if !name.is_empty()
        && (exists("/usr/share/xsessions", name)?.is_some()
            || exists("/usr/share/wayland-sessions", name)?.is_some())
    {
        return Ok(SlickChoice::Given(name.to_owned()));
    }
    let installed = Version::parse(version).ok();
    let listed: Vec<&str> = SLICK_GREETER_LIST
        .iter()
        .filter(|(_, since)| match (&installed, Version::parse(since)) {
            (_, Err(_)) => true,
            (Some(v), Ok(since)) => *v >= since,
            (None, Ok(_)) => *since == "0",
        })
        .map(|(n, _)| *n)
        .collect();
    for dir in ["/usr/share/xsessions", "/usr/share/wayland-sessions"] {
        for candidate in &listed {
            if let Some(path) = exists(dir, candidate)? {
                return Ok(SlickChoice::Listed((*candidate).to_owned(), path));
            }
        }
    }
    Ok(SlickChoice::Nothing)
}

/// A remembered session value and where it is written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Remembered {
    /// The session name.
    pub name: String,
    /// The file.
    pub path: String,
    /// The line.
    pub line: u32,
}

/// The user's AccountsService record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Accounts {
    /// The users directory may not be read.
    Unreadable,
    /// There is no record (or none that reads).
    Missing,
    /// The `[User]` keys, blank values left out.
    Record {
        /// `Session=`.
        session: Option<Remembered>,
        /// `XSession=`.
        xsession: Option<Remembered>,
    },
}

/// AccountsService's record of a user.
pub fn accounts_path(user: &str) -> String {
    format!("/var/lib/AccountsService/users/{user}")
}

impl Accounts {
    /// Reads a user's record.
    pub fn read(fs: &RootFs, user: &str) -> Result<Accounts, FsError> {
        let path = accounts_path(user);
        let bytes = match fs.read(&path) {
            Ok(Some(bytes)) => bytes,
            Ok(None) => return Ok(Accounts::Missing),
            Err(FsError::Io { source, .. }) if source.kind() == ErrorKind::PermissionDenied => {
                return Ok(Accounts::Unreadable);
            }
            Err(e) => return Err(e),
        };
        let keys = KeyFile::parse_group(&bytes, "User");
        let value = |key: &str| {
            keys.get(key).and_then(|e| {
                let name = e.value.trim();
                (!name.is_empty()).then(|| Remembered {
                    name: name.to_owned(),
                    path: path.clone(),
                    line: e.line,
                })
            })
        };
        Ok(Accounts::Record {
            session: value("Session"),
            xsession: value("XSession"),
        })
    }

    /// The session GDM acts on: `Session`, else `XSession`.
    pub fn session(&self) -> Option<&Remembered> {
        match self {
            Accounts::Record { session, xsession } => session.as_ref().or(xsession.as_ref()),
            _ => None,
        }
    }

    /// The X session LightDM acts on: `XSession`.
    pub fn xsession(&self) -> Option<&Remembered> {
        match self {
            Accounts::Record { xsession, .. } => xsession.as_ref(),
            _ => None,
        }
    }
}

/// The `[Desktop]` `Session=` of a dmrc file, blank values left out.
pub fn dmrc(fs: &RootFs, path: &str) -> Result<Option<Remembered>, FsError> {
    let Some(bytes) = fs.read(path)? else {
        return Ok(None);
    };
    let keys = KeyFile::parse_group(&bytes, "Desktop");
    Ok(keys.get("Session").and_then(|e| {
        let name = e.value.trim();
        (!name.is_empty()).then(|| Remembered {
            name: name.to_owned(),
            path: path.to_owned(),
            line: e.line,
        })
    }))
}

/// LightDM's cache of a user's dmrc.
pub fn dmrc_cache_path(user: &str) -> String {
    format!("/var/cache/lightdm/dmrc/{user}.dmrc")
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    /// A throw-away root.
    struct TempTree(crate::testutil::TempTree);

    impl TempTree {
        fn fs(&self) -> RootFs {
            RootFs::new(self.0.root()).unwrap()
        }

        fn file(&self, path: &str, contents: &str) -> &Self {
            self.0.file(path, contents);
            self
        }

        fn link(&self, path: &str, target: &str) -> &Self {
            self.0.link(path, target);
            self
        }

        /// An executable file.
        fn exe(&self, path: &str) -> &Self {
            self.0.file(path, "");
            std::fs::set_permissions(self.0.path(path), std::fs::Permissions::from_mode(0o755))
                .unwrap();
            self
        }

        fn remove(&self, path: &str) -> &Self {
            std::fs::remove_file(self.0.path(path)).unwrap();
            self
        }
    }

    fn tree() -> TempTree {
        TempTree(crate::testutil::TempTree::new())
    }

    #[test]
    fn globs_as_glib() {
        assert!(glob_match("*", "seat0"));
        assert!(glob_match("seat*", "seat0"));
        assert!(glob_match("seat?", "seat0"));
        assert!(glob_match("s*0", "seat0"));
        assert!(!glob_match("seat1", "seat0"));
        assert!(!glob_match("seat?0", "seat0"));
        assert!(glob_match("seat0", "seat0"));
    }

    #[test]
    fn gdm_booleans() {
        for t in ["true", "True", "TRUE", "1", " true "] {
            assert!(gdm_boolean(t), "{t}");
        }
        for f in ["false", "0", "no", "yes", "", "2"] {
            assert!(!gdm_boolean(f), "{f}");
        }
    }

    #[test]
    fn lexical_paths() {
        assert_eq!(lexical("/etc/systemd/system/../../../lib/x"), "/lib/x");
        assert_eq!(lexical("/a/./b//c"), "/a/b/c");
    }

    #[test]
    fn the_link_and_what_it_starts() {
        let t = tree();
        let fs = t.fs();
        assert_eq!(Starter::read(&fs).unwrap(), Starter::NoLink);
        t.link(LINK, "/dev/null");
        assert!(matches!(
            Starter::read(&fs).unwrap(),
            Starter::Masked { .. }
        ));
        t.remove(LINK);
        t.link(LINK, "/lib/systemd/system/gdm3.service");
        assert_eq!(
            Starter::read(&fs).unwrap(),
            Starter::Dangling {
                target: "/lib/systemd/system/gdm3.service".to_owned()
            }
        );
        // No /lib link in the root: /lib stands for /usr/lib.
        t.file(
            "/usr/lib/systemd/system/gdm3.service",
            "[Service]\nExecStartPre=/x\nExecStart=/usr/sbin/gdm3\n",
        );
        let Starter::Unit {
            name,
            path,
            program,
            present,
            kind,
            ..
        } = Starter::read(&fs).unwrap()
        else {
            panic!("a unit");
        };
        assert_eq!(name, "gdm3.service");
        assert_eq!(path, "/usr/lib/systemd/system/gdm3.service");
        assert_eq!(program, Some(("/usr/sbin/gdm3".to_owned(), 3)));
        assert!(!present);
        assert_eq!(kind, Kind::Gdm);
        t.exe("/usr/sbin/gdm3");
        assert_eq!(Starter::read(&fs).unwrap().kind(), Some(Kind::Gdm));
        // A relative target from the link's folder.
        t.remove(LINK);
        t.file(
            "/usr/lib/systemd/system/lightdm.service",
            "[Service]\nExecStart=/usr/sbin/lightdm\n",
        );
        t.exe("/usr/sbin/lightdm");
        t.link(LINK, "../../../usr/lib/systemd/system/lightdm.service");
        assert_eq!(Starter::read(&fs).unwrap().kind(), Some(Kind::LightDm));
    }

    #[test]
    fn the_chosen_unit() {
        let t = tree();
        let fs = t.fs();
        assert_eq!(chosen_unit(&fs).unwrap(), None);
        t.file(CHOSEN, "/usr/sbin/lightdm\n/usr/sbin/gdm3\n");
        assert_eq!(
            chosen_unit(&fs).unwrap().as_deref(),
            Some("lightdm.service")
        );
        t.file(CHOSEN, "\n/usr/sbin/gdm3\n");
        assert_eq!(chosen_unit(&fs).unwrap(), None);
    }

    #[test]
    fn a_regular_unit_needs_execstart_and_a_mask_can_be_indirect() {
        let t = tree();
        let fs = t.fs();
        t.file(LINK, "[Service]\nExecStartPre=/usr/bin/preflight\n");
        assert_eq!(
            Starter::read(&fs).unwrap(),
            Starter::Unit {
                target: None,
                name: "display-manager.service".to_owned(),
                path: LINK.to_owned(),
                program: None,
                present: false,
                kind: Kind::Other,
            }
        );
        t.file(LINK, "[Service]\nExecStart=-gdm3 --debug\n")
            .exe("/usr/sbin/gdm3");
        assert_eq!(Starter::read(&fs).unwrap().kind(), Some(Kind::Gdm));

        let alias = "/etc/systemd/system/gdm3.service";
        t.remove(LINK)
            .file("/dev/null", "")
            .link(alias, "/dev/null")
            .link(LINK, alias);
        assert_eq!(
            Starter::read(&fs).unwrap(),
            Starter::Masked {
                target: alias.to_owned()
            }
        );
    }

    fn installed(version: &str) -> BTreeMap<String, String> {
        BTreeMap::from([("gdm3".to_owned(), version.to_owned())])
    }

    #[test]
    fn gdm_builds_and_settings() {
        let t = tree();
        let fs = t.fs();
        let gdm = Gdm::read(&fs, &installed("50.3-0ubuntu0.2"))
            .unwrap()
            .unwrap();
        assert!(gdm.ubuntu && gdm.modern());
        assert_eq!(gdm.config, GDM_UBUNTU_CONFIG);
        let gdm = Gdm::read(&fs, &installed("48.0-2")).unwrap().unwrap();
        assert!(!gdm.ubuntu && !gdm.modern());
        assert_eq!(gdm.config, GDM_DEBIAN_CONFIG);
        t.file(GDM_DEBIAN_CONFIG, "[daemon]\nWaylandEnable=true\n");
        t.file(GDM_RUNTIME, "[daemon]\nWaylandEnable=false\n");
        let gdm = Gdm::read(&fs, &installed("48.0-2")).unwrap().unwrap();
        let a = gdm.assignment("WaylandEnable").unwrap();
        assert_eq!(
            (a.path.as_str(), a.line, a.value.as_str()),
            (GDM_RUNTIME, 2, "false")
        );
        assert!(Gdm::read(&fs, &BTreeMap::new()).unwrap().is_none());
    }

    #[test]
    fn gdm_46_48_types() {
        let t = tree();
        let fs = t.fs();
        t.exe("/usr/bin/Xwayland");
        t.exe("/usr/bin/Xorg");
        let types = |t: &TempTree| {
            Gdm::read(&t.fs(), &installed("46.2-1ubuntu1~24.04.11"))
                .unwrap()
                .unwrap()
                .types(&t.fs())
                .unwrap()
        };
        let both = types(&t).unwrap();
        assert_eq!(both.offered, [SessionKind::Wayland, SessionKind::X11]);
        t.file(GDM_UBUNTU_CONFIG, "[daemon]\nPreferredDisplayServer=xorg\n");
        assert_eq!(
            types(&t).unwrap().offered,
            [SessionKind::X11, SessionKind::Wayland]
        );
        t.file(GDM_UBUNTU_CONFIG, "[daemon]\nWaylandEnable=no\n");
        let off = types(&t).unwrap();
        assert_eq!(off.offered, [SessionKind::X11]);
        assert!(matches!(
            off.disabled[&SessionKind::Wayland],
            Disabled::Key(..)
        ));
        t.file(
            GDM_UBUNTU_CONFIG,
            "[daemon]\nWaylandEnable=false\nXorgEnable=0\n",
        );
        assert!(types(&t).unwrap().offered.is_empty());
        t.file(
            GDM_UBUNTU_CONFIG,
            "[daemon]\nPreferredDisplayServer=legacy-xorg\n",
        );
        assert!(types(&t).is_none());
        t.remove(GDM_UBUNTU_CONFIG);
        t.remove("/usr/bin/Xwayland");
        let types = types(&t).unwrap();
        assert_eq!(types.offered, [SessionKind::X11]);
        assert_eq!(
            types.disabled[&SessionKind::Wayland],
            Disabled::Program("/usr/bin/Xwayland")
        );
        let _ = fs;
    }

    #[test]
    fn gdm_49_types() {
        let t = tree();
        let gdm = |t: &TempTree| {
            Gdm::read(&t.fs(), &installed("50.3-0ubuntu0.2"))
                .unwrap()
                .unwrap()
        };
        let types = gdm(&t).types(&t.fs()).unwrap().unwrap();
        assert_eq!(types.offered, [SessionKind::Wayland]);
        assert_eq!(
            types.disabled[&SessionKind::X11],
            Disabled::Program("/usr/bin/Xorg")
        );
        t.exe("/usr/bin/X");
        let types = gdm(&t).types(&t.fs()).unwrap().unwrap();
        assert_eq!(types.offered, [SessionKind::Wayland, SessionKind::X11]);
        t.file(
            GDM_UBUNTU_CONFIG,
            "[daemon]\nWaylandEnable=false\nXorgEnable=False\n",
        );
        let types = gdm(&t).types(&t.fs()).unwrap().unwrap();
        assert_eq!(types.offered, [SessionKind::Wayland]);
    }

    #[test]
    fn legacy_gdm_ignores_non_utf8_runtime_and_honors_a_wayland_only_config() {
        let t = tree();
        let fs = t.fs();
        t.0.file(GDM_RUNTIME, b"[daemon]\nXorgEnable=true\n\xff");
        t.file(GDM_UBUNTU_CONFIG, "[daemon]\nXorgEnable=false\n")
            .exe("/usr/bin/Xwayland")
            .exe("/usr/bin/Xorg");
        assert!(Gdm::read(&fs, &installed("unversioned")).unwrap().is_none());
        let gdm = Gdm::read(&fs, &installed("46.2-1ubuntu1"))
            .unwrap()
            .unwrap();
        assert_eq!(
            gdm.types(&fs).unwrap().unwrap().offered,
            [SessionKind::Wayland]
        );
        let disabled = gdm.assignment("XorgEnable").unwrap();
        assert_eq!(
            (disabled.path.as_str(), disabled.line),
            (GDM_UBUNTU_CONFIG, 2)
        );
    }

    #[test]
    fn gdm_session_lookup_and_fallback() {
        let t = tree();
        let fs = t.fs();
        let gdm = Gdm::read(&fs, &installed("48.0-2")).unwrap().unwrap();
        let dirs = gdm.session_dirs(&[SessionKind::Wayland, SessionKind::X11]);
        t.file(
            "/usr/share/xsessions/i3.desktop",
            "[Desktop Entry]\nName=i3\nExec=i3\n",
        );
        t.file(
            "/usr/share/xsessions/hidden.desktop",
            "[Desktop Entry]\nName=a\nExec=a\n",
        );
        t.file(
            "/usr/local/share/xsessions/hidden.desktop",
            "[Desktop Entry]\nName=a\nHidden=true\n",
        );
        assert_eq!(
            gdm.fallback(&fs, &dirs).unwrap().unwrap().path,
            "/usr/share/xsessions/i3.desktop"
        );
        assert!(Gdm::session(&fs, &dirs, "hidden").unwrap().is_none());
        t.file(
            "/usr/share/xsessions/gnome.desktop",
            "[Desktop Entry]\nName=G\n",
        );
        assert_eq!(
            gdm.fallback(&fs, &dirs).unwrap().unwrap().path,
            "/usr/share/xsessions/gnome.desktop"
        );
        t.file(
            "/usr/share/xsessions/ubuntu.desktop",
            "[Desktop Entry]\nName=U\n",
        );
        // Debian's build has no ubuntu step.
        assert!(
            gdm.fallback(&fs, &dirs)
                .unwrap()
                .unwrap()
                .path
                .ends_with("gnome.desktop")
        );
        let ubuntu = Gdm::read(&fs, &installed("46.2-1ubuntu1"))
            .unwrap()
            .unwrap();
        assert!(
            ubuntu
                .fallback(&fs, &dirs)
                .unwrap()
                .unwrap()
                .path
                .ends_with("ubuntu.desktop")
        );
        // A TryExec that is not on systemd's PATH.
        t.file(
            "/usr/share/xsessions/ubuntu.desktop",
            "[Desktop Entry]\nName=U\nTryExec=/bin/nothing\n",
        );
        assert!(
            ubuntu
                .fallback(&fs, &dirs)
                .unwrap()
                .unwrap()
                .path
                .ends_with("gnome.desktop")
        );
    }

    #[test]
    fn lightdm_layers() {
        let t = tree();
        t.file(
            "/usr/share/lightdm/lightdm.conf.d/60-regolith.conf",
            "[Seat:*]\nuser-session=regolith-x11\ngreeter-session=slick-greeter\n",
        );
        t.file(
            "/usr/share/lightdm/lightdm.conf.d/50-slick.conf",
            "[Seat:*]\ngreeter-session=other\n",
        );
        t.file(
            "/etc/xdg/lightdm/lightdm.conf.d/10-xdg.conf",
            "[Seat:*]\nuser-session=b\n",
        );
        t.file(
            "/usr/local/share/lightdm/lightdm.conf.d/99-l.conf",
            "[Seat:*]\nuser-session=a\n",
        );
        t.file(
            "/etc/lightdm/lightdm.conf.d/50-x.conf.bak",
            "[Seat:*]\nuser-session=bak\n",
        );
        t.file(
            "/etc/lightdm/lightdm.conf.d/60-broken.conf",
            "[Seat:*]\nuser-session=broken\nnonsense\n",
        );
        let config = LightDm::read(&t.fs()).unwrap();
        let (name, at) = config.user_session();
        assert_eq!(name, "b");
        assert_eq!(
            at.unwrap().path,
            "/etc/xdg/lightdm/lightdm.conf.d/10-xdg.conf"
        );
        assert_eq!(config.greeter().unwrap().value, "slick-greeter");
        t.file(
            LIGHTDM_CONF,
            "[SeatDefaults]\nuser-session=c\n[Seat:seat*]\ngreeter-session=g\n",
        );
        let config = LightDm::read(&t.fs()).unwrap();
        assert_eq!(config.user_session().0, "c");
        assert_eq!(config.greeter().unwrap().value, "g");
        t.file(
            "/etc/lightdm/lightdm.conf.d/97-seat.conf",
            "[Seat:seat0]\nuser-session=d\n",
        );
        // The seat group appears in a file read before lightdm.conf, and still
        // overrides `[Seat:*]`.
        assert_eq!(LightDm::read(&t.fs()).unwrap().user_session().0, "d");
        let empty = LightDm::read(&tree().fs()).unwrap();
        assert_eq!(
            empty.user_session(),
            (LIGHTDM_DEFAULT_SESSION.to_owned(), None)
        );
        assert_eq!(empty.sessions_directory().0.len(), 3);
    }

    #[test]
    fn lightdm_ignores_non_utf8_files_and_localized_seat_keys() {
        let t = tree();
        t.0.file(
            "/etc/lightdm/lightdm.conf.d/90-broken.conf",
            b"[Seat:*]\nuser-session=bad\n\xff",
        );
        t.file(
            LIGHTDM_CONF,
            "[LightDM]\nuser-session=global\n[Seat:seat0*]\nuser-session=xfce\nuser-session[fr]=translated\n",
        );
        let config = LightDm::read(&t.fs()).unwrap();
        let (name, source) = config.user_session();
        assert_eq!(name, "xfce");
        let source = source.unwrap();
        assert_eq!((source.path.as_str(), source.line), (LIGHTDM_CONF, 4));
        assert!(config.seat("user-session[fr]").is_none());
    }

    #[test]
    fn slick_greeter_lists() {
        let t = tree();
        let fs = t.fs();
        t.file(
            "/usr/share/wayland-sessions/sway.desktop",
            "[Desktop Entry]\n",
        );
        t.file("/usr/share/xsessions/icewm.desktop", "[Desktop Entry]\n");
        assert_eq!(
            slick_greeter_choice(&fs, "2.2.5-1", "gone").unwrap(),
            SlickChoice::Listed(
                "icewm".to_owned(),
                "/usr/share/xsessions/icewm.desktop".to_owned()
            )
        );
        t.remove("/usr/share/xsessions/icewm.desktop");
        assert_eq!(
            slick_greeter_choice(&fs, "2.2.5-1", "gone").unwrap(),
            SlickChoice::Listed(
                "sway".to_owned(),
                "/usr/share/wayland-sessions/sway.desktop".to_owned()
            )
        );
        assert_eq!(
            slick_greeter_choice(&fs, "2.0.9-1", "gone").unwrap(),
            SlickChoice::Nothing
        );
        assert_eq!(
            slick_greeter_choice(&fs, "2.0.9-1", "sway").unwrap(),
            SlickChoice::Given("sway".to_owned())
        );
    }

    #[test]
    fn slick_greeter_unknown_version_uses_only_original_list_entries() {
        let t = tree();
        let fs = t.fs();
        let icewm = "/usr/share/xsessions/icewm.desktop";
        let xfce = "/usr/share/xsessions/xfce.desktop";
        t.file(icewm, "[Desktop Entry]\n");
        assert_eq!(
            slick_greeter_choice(&fs, "", "gone").unwrap(),
            SlickChoice::Nothing
        );
        t.file(xfce, "[Desktop Entry]\n");
        assert_eq!(
            slick_greeter_choice(&fs, "", "gone").unwrap(),
            SlickChoice::Listed("xfce".to_owned(), xfce.to_owned())
        );
    }

    #[test]
    fn remembered_sessions() {
        let t = tree();
        let fs = t.fs();
        assert_eq!(Accounts::read(&fs, "u").unwrap(), Accounts::Missing);
        assert!(Accounts::Missing.xsession().is_none());
        t.file(&accounts_path("u"), "[User]\nXSession=ubuntu\nSession=\n");
        let a = Accounts::read(&fs, "u").unwrap();
        assert_eq!(a.session().unwrap().name, "ubuntu");
        t.file(
            &accounts_path("u"),
            "[User]\nXSession=ubuntu\nSession=regolith-wayland\n",
        );
        let a = Accounts::read(&fs, "u").unwrap();
        assert_eq!(a.session().unwrap().name, "regolith-wayland");
        assert_eq!(a.xsession().unwrap().name, "ubuntu");
        t.file("/var/lib/fixture-user/.dmrc", "[Desktop]\nSession=xfce\n");
        assert_eq!(
            dmrc(&fs, "/var/lib/fixture-user/.dmrc")
                .unwrap()
                .unwrap()
                .line,
            2
        );
    }
}
