//! The display manager on Debian, Ubuntu and Fedora, from files alone:
//! which one systemd starts, which sessions its login screen offers, and
//! which session it starts for a user.
//!
//! - **Which one starts.** systemd starts `display-manager.service`, the
//!   link [`LINK`]. The link is followed inside the root (a relative target
//!   from the link's directory; `/lib` as the root's own alias of
//!   `/usr/lib`), and the base name of the program on the unit's first
//!   `ExecStart=` line tells the display manager: `gdm3` or `gdm` is GDM,
//!   `lightdm` is LightDM, `sddm` is SDDM, anything else (Plasma Login
//!   Manager's `plasmalogin`, say) another one. On Debian and Ubuntu,
//!   gdm3's and lightdm's maintainer scripts point the link at the unit
//!   [`CHOSEN`] names at every `configure`. Fedora has no such file: each
//!   package presets its unit on first install, so the first display manager
//!   installed owns the link until `systemctl enable --force` moves it or its
//!   package is removed ([`RPM_PACKAGES`]).
//! - **GDM** ([`Gdm`]): on Debian and Ubuntu the installed `gdm3` package's
//!   version tells the build (a version holding `ubuntu` is Ubuntu's:
//!   `/etc/gdm3/custom.conf` and the `ubuntu` fallback; any other is
//!   Debian's: `/etc/gdm3/daemon.conf`) and the generation (46/48, or 49
//!   and later). On Fedora the package is `gdm`, the file
//!   `/etc/gdm/custom.conf` and the runtime file `/run/gdm/custom.conf`.
//!   A setting comes from the runtime file, then the configuration file,
//!   then the built-in default. 46/48 offer the enabled session types, the
//!   preferred one first; 49 and later always offer Wayland, and X11 when
//!   `XorgEnable` is true and an X server is installed. The daemon looks a
//!   session file up by name through the directories of the offered types;
//!   one with `Hidden=true` or a `TryExec` not found on GDM's `PATH` is no
//!   session. Without a remembered session GDM falls back to `ubuntu`
//!   (Ubuntu's build), then `gnome`, then the first session name in byte
//!   order.
//! - **GDM's session menu** ([`Gdm::menu_dirs`], 46 and later): the list
//!   libgdm builds for the greeter takes the earliest copy of a name that
//!   loads and has a `Name`, in its own directory order, and drops it when
//!   that copy sets `NoDisplay` or `Hidden` to a GLib true (`true` or `1`,
//!   in that letter case) or its `TryExec` is not found. The daemon's lookup
//!   does not consult `NoDisplay`.
//! - **SDDM** ([`Sddm`]): every file of `/usr/lib/sddm/sddm.conf.d` and
//!   `/etc/sddm.conf.d` in name order, then `/etc/sddm.conf`, a later
//!   assignment replacing an earlier one. The greeter lists each type's
//!   `SessionDir` entries in order (Wayland first, X11 first for a
//!   Debian/Ubuntu build older than 0.21), names in case-insensitive order,
//!   each name's file from the earliest entry holding it; a file whose
//!   `Hidden` or `NoDisplay` is the word `true`, or whose `TryExec` fails,
//!   is left out. It preselects the session whose path is `[Last] Session`
//!   of its state file ([`SddmState`]), else the first listed one;
//!   `[Autologin]` names the session started without a login.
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
use super::{User, join, tidy};
use crate::gsettings::keyfile;
use crate::installed::PackageSystem;
use crate::os_release;
use crate::rootfs::{FileKind, FsError, RootFs};
use crate::version::Version;

/// The link systemd starts the display manager through.
pub const LINK: &str = "/etc/systemd/system/display-manager.service";

/// The file naming the chosen display manager's program.
pub const CHOSEN: &str = "/etc/X11/default-display-manager";

/// The display manager packages whose presence makes a missing link matter.
pub const PACKAGES: [&str; 3] = ["gdm3", "lightdm", "sddm"];

/// The rpm display manager packages whose presence makes a missing or
/// masked link matter, each with the unit it installs, in the order the
/// unit to enable is picked from.
pub const RPM_PACKAGES: [(&str, &str); 4] = [
    ("gdm", "gdm.service"),
    ("lightdm", "lightdm.service"),
    ("sddm", "sddm.service"),
    ("plasma-login-manager", "plasmalogin.service"),
];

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
    /// SDDM (`sddm`).
    Sddm,
    /// Any other program (Plasma Login Manager's `plasmalogin`, say).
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
                    "sddm" => Kind::Sddm,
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

/// A GLib key file boolean, as libgdm reads a session file's keys: `true`
/// or `1` exactly, trailing blanks allowed; `True` and anything else are
/// false.
pub fn glib_boolean(value: &str) -> bool {
    let value = value.trim();
    value == "true" || value == "1"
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
/// Fedora's GDM configuration file.
pub const GDM_FEDORA_CONFIG: &str = "/etc/gdm/custom.conf";
/// Fedora's GDM runtime file; no boot-time step writes it, but GDM reads it
/// when it exists.
pub const GDM_FEDORA_RUNTIME: &str = "/run/gdm/custom.conf";

/// The session directories GDM's menu reads before the data directories,
/// when it offers X11 sessions.
pub const GDM_MENU_SYSTEM_DIRS: [&str; 3] = [
    "/etc/X11/sessions",
    "/etc/dm/Sessions",
    "/usr/share/gdm/BuiltInSessions",
];

/// The greeter's `XDG_DATA_DIRS` on GDM 49 and later: its own directory,
/// then the system data directories.
pub const GDM_GREETER_DATA_DIRS: [&str; 3] =
    ["/usr/share/gdm/greeter", "/usr/local/share", "/usr/share"];

/// The greeter's `XDG_DATA_DIRS` on GDM 46 to 48: its own directory,
/// `/usr/share`, then the system data directories.
pub const GDM_LEGACY_GREETER_DATA_DIRS: [&str; 3] =
    ["/usr/share/gdm/greeter", "/usr/share", "/usr/local/share"];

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
    /// `Hidden` as written, and its line.
    pub hidden_value: Option<(String, u32)>,
    /// `NoDisplay` as written, and its line.
    pub no_display_value: Option<(String, u32)>,
    /// Whether it sets a non-empty `Exec`.
    pub exec: bool,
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
        let written = |key: &str| keys.get(key).map(|e| (e.value.trim().to_owned(), e.line));
        Ok(Some(SessionFile {
            path: path.to_owned(),
            valid: keys.valid && keys.first_group.is_some(),
            name: keys.string("Name").filter(|n| !n.trim().is_empty()),
            hidden: line_if_true("Hidden"),
            no_display: line_if_true("NoDisplay"),
            try_exec,
            hidden_value: written("Hidden"),
            no_display_value: written("NoDisplay"),
            exec: keys.get("Exec").is_some_and(|e| !e.value.trim().is_empty()),
        }))
    }

    /// Reads a session file the doctor can load; `None` when it is not a
    /// regular file or cannot be read: access to it or to a directory on
    /// its way is denied, its links loop, it is too large, or reading it
    /// fails otherwise. A display manager walking its directories passes
    /// such a copy over and takes the next one, so the callers do too.
    pub fn read_readable(fs: &RootFs, path: &str) -> Result<Option<SessionFile>, FsError> {
        match Self::read(fs, path) {
            Err(FsError::Io { .. } | FsError::TooManyLinks(_) | FsError::TooLarge(_)) => Ok(None),
            other => other,
        }
    }

    /// The key and line that drop it from GDM's session menu: `NoDisplay`,
    /// then `Hidden`, set to a GLib true ([`glib_boolean`]).
    pub fn menu_dropped(&self) -> Option<(&'static str, &str, u32)> {
        [
            ("NoDisplay", &self.no_display_value),
            ("Hidden", &self.hidden_value),
        ]
        .into_iter()
        .find_map(|(key, value)| {
            let (value, line) = value.as_ref()?;
            glib_boolean(value).then_some((key, value.as_str(), *line))
        })
    }

    /// The key and line that leave it out of SDDM's list: `Hidden`, then
    /// `NoDisplay`, set to the word `true` in any case (`1` does not count).
    pub fn sddm_hidden(&self) -> Option<(&'static str, &str, u32)> {
        [
            ("Hidden", &self.hidden_value),
            ("NoDisplay", &self.no_display_value),
        ]
        .into_iter()
        .find_map(|(key, value)| {
            let (value, line) = value.as_ref()?;
            value
                .eq_ignore_ascii_case("true")
                .then_some((key, value.as_str(), *line))
        })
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
    /// The installed `gdm3` (or Fedora's `gdm`) version.
    pub version: String,
    /// Whether it is Ubuntu's build.
    pub ubuntu: bool,
    /// The upstream major version.
    pub major: u32,
    /// The configuration file the build reads.
    pub config: &'static str,
    /// The runtime file the build reads first.
    pub runtime_path: &'static str,
    /// The runtime file's groups, if it is a key file.
    runtime: Option<keyfile::Groups>,
    /// The configuration file's groups, if it is a key file.
    file: Option<keyfile::Groups>,
}

/// The upstream major of a package version: the leading digits once the
/// epoch is dropped.
fn upstream_major(version: &str) -> Option<u32> {
    let upstream = version.split_once(':').map_or(version, |(_, r)| r);
    let digits: String = upstream.chars().take_while(char::is_ascii_digit).collect();
    digits.parse::<u32>().ok()
}

impl Gdm {
    /// GDM as the installed `gdm3` package builds it; `None` without one or
    /// with a version whose major cannot be read.
    pub fn read(fs: &RootFs, installed: &BTreeMap<String, String>) -> Result<Option<Gdm>, FsError> {
        let Some(version) = installed.get("gdm3") else {
            return Ok(None);
        };
        let Some(major) = upstream_major(version) else {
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
            runtime_path: GDM_RUNTIME,
            runtime: key_file(fs, GDM_RUNTIME)?,
            file: key_file(fs, config)?,
        }))
    }

    /// GDM as the root's package family builds it: Debian's and Ubuntu's
    /// `gdm3` on a dpkg root ([`Gdm::read`]), Fedora's `gdm` on an rpm root
    /// whose os-release `ID` is `fedora`. `None` otherwise: other rpm
    /// systems build GDM without X11 and are not modelled.
    pub fn read_for(
        fs: &RootFs,
        installed: &BTreeMap<String, String>,
        system: PackageSystem,
    ) -> Result<Option<Gdm>, FsError> {
        if system == PackageSystem::Dpkg {
            return Self::read(fs, installed);
        }
        if !os_release::read(fs)?.is_some_and(|osr| osr.id() == "fedora") {
            return Ok(None);
        }
        let Some(version) = installed.get("gdm") else {
            return Ok(None);
        };
        let Some(major) = upstream_major(version) else {
            return Ok(None);
        };
        Ok(Some(Gdm {
            version: version.clone(),
            ubuntu: false,
            major,
            config: GDM_FEDORA_CONFIG,
            runtime_path: GDM_FEDORA_RUNTIME,
            runtime: key_file(fs, GDM_FEDORA_RUNTIME)?,
            file: key_file(fs, GDM_FEDORA_CONFIG)?,
        }))
    }

    /// Whether this is GDM 49 or later.
    pub fn modern(&self) -> bool {
        self.major >= 49
    }

    /// Whether the login screen's session menu is libgdm's list with its
    /// earliest-copy rule: GDM 46 and later.
    pub fn has_menu(&self) -> bool {
        self.major >= 46
    }

    /// The directories the greeter's session menu takes copies of a session
    /// name from, earliest first, for a session of `kind`. On 49 and later
    /// one list serves both types: the system directories and each
    /// `<xdg>/xsessions` when X11 sessions are offered, then each
    /// `<xdg>/wayland-sessions`. On 46 to 48 each type has its own list.
    pub fn menu_dirs(&self, kind: SessionKind, offered: &[SessionKind]) -> Vec<String> {
        let mut dirs: Vec<String> = Vec::new();
        if self.modern() {
            if offered.contains(&SessionKind::X11) {
                dirs.extend(GDM_MENU_SYSTEM_DIRS.iter().map(|d| (*d).to_owned()));
                dirs.extend(GDM_GREETER_DATA_DIRS.iter().map(|d| join(d, "xsessions")));
            }
            if offered.contains(&SessionKind::Wayland) {
                dirs.extend(
                    GDM_GREETER_DATA_DIRS
                        .iter()
                        .map(|d| join(d, "wayland-sessions")),
                );
            }
            return dirs;
        }
        match kind {
            SessionKind::X11 => {
                dirs.extend(
                    GDM_LEGACY_GREETER_DATA_DIRS
                        .iter()
                        .map(|d| join(d, "xsessions")),
                );
                dirs.extend(GDM_MENU_SYSTEM_DIRS.iter().map(|d| (*d).to_owned()));
                dirs.push("/usr/share/xsessions".to_owned());
            }
            SessionKind::Wayland => {
                dirs.extend(
                    GDM_LEGACY_GREETER_DATA_DIRS
                        .iter()
                        .map(|d| join(d, "wayland-sessions")),
                );
                dirs.push("/usr/share/wayland-sessions".to_owned());
            }
        }
        dirs
    }

    /// The copy of a session name the menu takes: the first file in `dirs`
    /// that loads as a key file and has a `Name`. A copy that cannot be
    /// read is no copy, as one without a `Name` is not: libgdm's loader
    /// returns on the load error and keeps a later directory's copy.
    pub fn menu_copy(
        fs: &RootFs,
        dirs: &[String],
        name: &str,
    ) -> Result<Option<SessionFile>, FsError> {
        for dir in dirs {
            let path = join(dir, &format!("{name}.desktop"));
            if let Some(file) = SessionFile::read_readable(fs, &path)? {
                if file.valid && file.name.is_some() {
                    return Ok(Some(file));
                }
            }
        }
        Ok(None)
    }

    /// The assignment in force of a `[daemon]` key: the runtime file's, else
    /// the configuration file's; `None` when neither sets it.
    pub fn assignment(&self, key: &str) -> Option<Assignment> {
        [
            (self.runtime_path, &self.runtime),
            (self.config, &self.file),
        ]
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

/// LightDM's built-in `user-session` on Debian and Ubuntu.
pub const LIGHTDM_DEFAULT_SESSION: &str = "lightdm-xsession";

/// LightDM's built-in `user-session` on Fedora, whose build keeps
/// upstream's default; Fedora ships no session file of that name.
pub const LIGHTDM_FEDORA_DEFAULT_SESSION: &str = "default";

/// LightDM's built-in `sessions-directory`.
pub const LIGHTDM_DEFAULT_SESSIONS_DIRECTORY: &str =
    "/usr/share/lightdm/sessions:/usr/share/xsessions:/usr/share/wayland-sessions";

/// LightDM's configuration, layered.
#[derive(Debug, Clone)]
pub struct LightDm {
    /// Every group with its keys' last assignments.
    groups: BTreeMap<String, BTreeMap<String, Assignment>>,
    /// The groups in the order they first appear.
    order: Vec<String>,
    /// The build's `user-session` when no file sets one.
    builtin_session: &'static str,
}

impl LightDm {
    /// Reads and layers every configuration file, with Debian's and
    /// Ubuntu's built-in `user-session`.
    pub fn read(fs: &RootFs) -> Result<LightDm, FsError> {
        Self::read_for(fs, PackageSystem::Dpkg)
    }

    /// Reads and layers every configuration file, with the built-in
    /// `user-session` of the root's package family.
    pub fn read_for(fs: &RootFs, system: PackageSystem) -> Result<LightDm, FsError> {
        let mut files: Vec<String> = Vec::new();
        for dir in LIGHTDM_DIRS {
            for name in fs.read_dir(dir)? {
                if name.ends_with(".conf") {
                    files.push(join(dir, &name));
                }
            }
        }
        files.push(LIGHTDM_CONF.to_owned());
        let mut config = LightDm {
            groups: BTreeMap::new(),
            order: Vec::new(),
            builtin_session: match system {
                PackageSystem::Dpkg => LIGHTDM_DEFAULT_SESSION,
                PackageSystem::Rpm => LIGHTDM_FEDORA_DEFAULT_SESSION,
            },
        };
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
            None => (self.builtin_session.to_owned(), None),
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

/// SDDM's vendor configuration directory, read first.
pub const SDDM_VENDOR_DIR: &str = "/usr/lib/sddm/sddm.conf.d";

/// SDDM's administrator configuration directory, read second.
pub const SDDM_ADMIN_DIR: &str = "/etc/sddm.conf.d";

/// SDDM's main configuration file, read last.
pub const SDDM_CONF: &str = "/etc/sddm.conf";

/// SDDM's state file when the passwd file has no `sddm` user; every
/// supported family gives that user this directory as its home.
pub const SDDM_STATE: &str = "/var/lib/sddm/state.conf";

/// SDDM's built-in `[X11] SessionDir`.
pub const SDDM_X11_DIRS: [&str; 2] = ["/usr/local/share/xsessions", "/usr/share/xsessions"];

/// SDDM's built-in `[Wayland] SessionDir`.
pub const SDDM_WAYLAND_DIRS: [&str; 2] = [
    "/usr/local/share/wayland-sessions",
    "/usr/share/wayland-sessions",
];

/// SDDM's built-in `[X11] ServerPath`.
pub const SDDM_SERVER_PATH: &str = "/usr/bin/X";

/// SDDM's built-in `[Users] DefaultPath` on Debian and Ubuntu.
pub const SDDM_DEBIAN_PATH: &str = "/bin:/usr/bin";

/// SDDM's built-in `[Users] DefaultPath` on Fedora.
pub const SDDM_FEDORA_PATH: &str = "/usr/local/bin:/usr/bin:/usr/local/sbin:/usr/sbin";

/// What SDDM's login screen runs on (`[General] DisplayServer`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DisplayServer {
    /// `x11`, and any value SDDM does not know: an X server run as root.
    X11,
    /// `x11-user`: an X server run as the `sddm` user.
    X11User,
    /// `wayland`: a Wayland compositor; X11 sessions still start an X
    /// server.
    Wayland,
}

/// Adds one SDDM settings file to `into`. Text after a `#` is dropped
/// wherever it appears; a `[Section]` line opens a section (lines before
/// the first one set `[General]`; `[XDisplay]` is `[X11]` and
/// `[WaylandDisplay]` is `[Wayland]`); a `name=value` line, both sides
/// trimmed, overrides what `into` holds for that key.
fn sddm_settings(text: &str, path: &str, into: &mut BTreeMap<(String, String), Assignment>) {
    let mut section = "General".to_owned();
    for (index, raw) in text.lines().enumerate() {
        let line = raw.split('#').next().unwrap_or_default().trim();
        if line.is_empty() {
            continue;
        }
        if let Some(rest) = line.strip_prefix('[') {
            if let Some(close) = rest.find(']') {
                section = match &rest[..close] {
                    "XDisplay" => "X11",
                    "WaylandDisplay" => "Wayland",
                    other => other,
                }
                .to_owned();
                continue;
            }
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        into.insert(
            (section.clone(), key.trim().to_owned()),
            Assignment {
                value: value.trim().to_owned(),
                path: path.to_owned(),
                line: index as u32 + 1,
            },
        );
    }
}

/// Reads one SDDM settings file into `into`; a file that is missing, no
/// regular file or not readable adds nothing.
fn sddm_file(
    fs: &RootFs,
    path: &str,
    into: &mut BTreeMap<(String, String), Assignment>,
) -> Result<(), FsError> {
    if let Some(bytes) = readable_file(fs, path)?.flatten() {
        sddm_settings(&String::from_utf8_lossy(&bytes), path, into);
    }
    Ok(())
}

/// A regular file's bytes: `Some(None)` when it is missing or no regular
/// file, `None` when looking at it is denied.
fn readable_file(fs: &RootFs, path: &str) -> Result<Option<Option<Vec<u8>>>, FsError> {
    let denied = |e: &FsError| matches!(e, FsError::Io { source, .. } if source.kind() == ErrorKind::PermissionDenied);
    match fs.kind(path) {
        Ok(FileKind::File) => {}
        Ok(_) => return Ok(Some(None)),
        Err(e) if denied(&e) => return Ok(None),
        Err(e) => return Err(e),
    }
    match fs.read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if denied(&e) => Ok(None),
        Err(e) => Err(e),
    }
}

/// A session on SDDM's greeter list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listed {
    /// The session's name.
    pub name: String,
    /// Its type.
    pub kind: SessionKind,
    /// The file it resolves to; its path is `<SessionDir entry>/<name>.desktop`.
    pub file: SessionFile,
}

/// SDDM's configuration, layered, with the facts of the installed build.
#[derive(Debug, Clone)]
pub struct Sddm {
    /// Each `(section, key)`'s assignment in force.
    settings: BTreeMap<(String, String), Assignment>,
    /// Whether the built-in values are Fedora's.
    fedora: bool,
    /// Whether the greeter lists X11 sessions first (and autologin looks in
    /// the X11 directories first).
    x11_first: bool,
}

impl Sddm {
    /// Reads every configuration file: each file of [`SDDM_VENDOR_DIR`],
    /// then of [`SDDM_ADMIN_DIR`] (name order, dot files and directories
    /// left out), then [`SDDM_CONF`]. `system` selects the family's
    /// built-in values; `version` is the installed `sddm` package's, `None`
    /// for an install without one, which behaves as 0.21 and later.
    pub fn read(
        fs: &RootFs,
        system: PackageSystem,
        version: Option<&str>,
    ) -> Result<Sddm, FsError> {
        let mut settings = BTreeMap::new();
        for dir in [SDDM_VENDOR_DIR, SDDM_ADMIN_DIR] {
            for name in fs.read_dir(dir)? {
                if !name.starts_with('.') {
                    sddm_file(fs, &join(dir, &name), &mut settings)?;
                }
            }
        }
        sddm_file(fs, SDDM_CONF, &mut settings)?;
        let older_than_021 = version.is_some_and(|v| {
            matches!(
                (Version::parse(v), Version::parse("0.21")),
                (Ok(v), Ok(first)) if v < first
            )
        });
        Ok(Sddm {
            settings,
            fedora: system == PackageSystem::Rpm,
            x11_first: system == PackageSystem::Dpkg && older_than_021,
        })
    }

    /// A key's assignment in force.
    pub fn get(&self, section: &str, key: &str) -> Option<&Assignment> {
        self.settings.get(&(section.to_owned(), key.to_owned()))
    }

    /// What the login screen runs on, and the assignment that says so
    /// (`None` for the built-in value: `x11` on Debian and Ubuntu, `wayland`
    /// on Fedora).
    pub fn display_server(&self) -> (DisplayServer, Option<&Assignment>) {
        let at = self.get("General", "DisplayServer");
        let builtin = if self.fedora { "wayland" } else { "x11" };
        let value = at.map_or(builtin, |a| a.value.as_str());
        let server = if value.eq_ignore_ascii_case("wayland") {
            DisplayServer::Wayland
        } else if value.eq_ignore_ascii_case("x11-user") {
            DisplayServer::X11User
        } else {
            DisplayServer::X11
        };
        (server, at)
    }

    /// The X server SDDM runs (`[X11] ServerPath`), and its assignment
    /// (`None` for the built-in [`SDDM_SERVER_PATH`]).
    pub fn server_path(&self) -> (String, Option<&Assignment>) {
        match self.get("X11", "ServerPath") {
            Some(a) => (a.value.clone(), Some(a)),
            None => (SDDM_SERVER_PATH.to_owned(), None),
        }
    }

    /// The built-in `SessionDir` of a type.
    pub fn builtin_dirs(kind: SessionKind) -> &'static [&'static str] {
        match kind {
            SessionKind::X11 => &SDDM_X11_DIRS,
            SessionKind::Wayland => &SDDM_WAYLAND_DIRS,
        }
    }

    /// A type's effective `SessionDir` entries and the assignment in force
    /// (`None` for the built-in list): comma-separated, each trimmed, empty
    /// ones left out.
    pub fn session_dirs(&self, kind: SessionKind) -> (Vec<String>, Option<&Assignment>) {
        let section = match kind {
            SessionKind::X11 => "X11",
            SessionKind::Wayland => "Wayland",
        };
        match self.get(section, "SessionDir") {
            Some(a) => (
                a.value
                    .split(',')
                    .map(str::trim)
                    .filter(|d| !d.is_empty())
                    .map(str::to_owned)
                    .collect(),
                Some(a),
            ),
            None => (
                Self::builtin_dirs(kind)
                    .iter()
                    .map(|d| (*d).to_owned())
                    .collect(),
                None,
            ),
        }
    }

    /// The effective `[Users] DefaultPath`, the greeter's `PATH` when
    /// `/etc/environment` sets none.
    pub fn default_path(&self) -> Vec<String> {
        let builtin = if self.fedora {
            SDDM_FEDORA_PATH
        } else {
            SDDM_DEBIAN_PATH
        };
        self.get("Users", "DefaultPath")
            .map_or(builtin, |a| a.value.as_str())
            .split(':')
            .filter(|e| e.starts_with('/'))
            .map(str::to_owned)
            .collect()
    }

    /// The session types in the order the greeter lists them, which is
    /// also the order autologin looks them up in.
    pub fn type_order(&self) -> [SessionKind; 2] {
        if self.x11_first {
            [SessionKind::X11, SessionKind::Wayland]
        } else {
            [SessionKind::Wayland, SessionKind::X11]
        }
    }

    /// The file SDDM takes for a session name of a type: the earliest
    /// `SessionDir` entry holding a readable `<name>.desktop`.
    pub fn session_file(
        &self,
        fs: &RootFs,
        kind: SessionKind,
        name: &str,
    ) -> Result<Option<SessionFile>, FsError> {
        for dir in self.session_dirs(kind).0 {
            let path = join(&dir, &format!("{name}.desktop"));
            if let Some(file) = SessionFile::read_readable(fs, &path)? {
                return Ok(Some(file));
            }
        }
        Ok(None)
    }

    /// Whether the greeter lists a session's file: neither `Hidden` nor
    /// `NoDisplay` is `true`, and its `TryExec`, if any, resolves on `path`
    /// (an absolute one must be an executable file).
    pub fn lists(fs: &RootFs, file: &SessionFile, path: &[String]) -> Result<bool, FsError> {
        Ok(file.sddm_hidden().is_none() && file.try_exec_resolves(fs, path)?)
    }

    /// The greeter's session list, in order: for each type, the
    /// `SessionDir` entries in order and each entry's `*.desktop` names in
    /// case-insensitive order, a name already seen skipped. Wayland
    /// sessions are listed as if `/dev/dri` exists.
    pub fn list(&self, fs: &RootFs, path: &[String]) -> Result<Vec<Listed>, FsError> {
        let mut out = Vec::new();
        for kind in self.type_order() {
            let mut names: Vec<String> = Vec::new();
            for dir in self.session_dirs(kind).0 {
                let mut here: Vec<String> = Vec::new();
                for entry in fs.read_dir(&dir)? {
                    let Some(name) = entry.strip_suffix(".desktop") else {
                        continue;
                    };
                    if !name.is_empty() && fs.kind(join(&dir, &entry))? == FileKind::File {
                        here.push(name.to_owned());
                    }
                }
                here.sort_by_key(|n| n.to_lowercase());
                for name in here {
                    if !names.contains(&name) {
                        names.push(name);
                    }
                }
            }
            for name in names {
                let Some(file) = self.session_file(fs, kind, &name)? else {
                    continue;
                };
                if Self::lists(fs, &file, path)? {
                    out.push(Listed { name, kind, file });
                }
            }
        }
        Ok(out)
    }

    /// `[Autologin] User`.
    pub fn autologin_user(&self) -> Option<&Assignment> {
        self.get("Autologin", "User")
    }

    /// `[Autologin] Session`.
    pub fn autologin_session(&self) -> Option<&Assignment> {
        self.get("Autologin", "Session")
    }

    /// The session file autologin starts for a value: a session name with
    /// or without `.desktop`, or a full path sitting directly in one of the
    /// `SessionDir` entries, looked up through the types in
    /// [`Sddm::type_order`]. `Hidden` and `TryExec` are not consulted.
    pub fn autologin_file(&self, fs: &RootFs, value: &str) -> Result<Option<SessionFile>, FsError> {
        let value = value.trim();
        if value.is_empty() {
            return Ok(None);
        }
        for kind in self.type_order() {
            for dir in self.session_dirs(kind).0 {
                let path = if value.starts_with('/') {
                    let parent = value.rsplit_once('/').map_or("/", |(p, _)| p);
                    if tidy(parent) != tidy(&dir) {
                        continue;
                    }
                    value.to_owned()
                } else {
                    let name = value.strip_suffix(".desktop").unwrap_or(value);
                    join(&dir, &format!("{name}.desktop"))
                };
                if let Some(file) = SessionFile::read_readable(fs, &path)? {
                    return Ok(Some(file));
                }
            }
        }
        Ok(None)
    }
}

/// SDDM's state file: one file for the whole machine, no `conf.d`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SddmState {
    /// The file, a path inside the root.
    pub path: String,
    /// `[Last] Session`: the full path of the session file behind the last
    /// successful login.
    pub last: Option<Assignment>,
}

impl SddmState {
    /// The state file's path: `state.conf` in the home of the passwd user
    /// `sddm`, else [`SDDM_STATE`].
    pub fn path(users: &[User]) -> String {
        users
            .iter()
            .find(|u| u.name == "sddm")
            .map_or_else(|| SDDM_STATE.to_owned(), |u| join(&u.home, "state.conf"))
    }

    /// Reads the state file; `None` when reading it is denied (the `sddm`
    /// user's home is often closed to others), so the preselection cannot
    /// be told.
    pub fn read(fs: &RootFs, users: &[User]) -> Result<Option<SddmState>, FsError> {
        let path = Self::path(users);
        let mut settings = BTreeMap::new();
        match readable_file(fs, &path)? {
            None => return Ok(None),
            Some(Some(bytes)) => {
                sddm_settings(&String::from_utf8_lossy(&bytes), &path, &mut settings);
            }
            Some(None) => {}
        }
        let last = settings.remove(&("Last".to_owned(), "Session".to_owned()));
        Ok(Some(SddmState { path, last }))
    }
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

    #[test]
    fn sddm_and_plasma_login_manager_links_classify() {
        let t = tree();
        let fs = t.fs();
        t.file(
            "/usr/lib/systemd/system/sddm.service",
            "[Service]\nExecStart=/usr/bin/sddm\n",
        )
        .exe("/usr/bin/sddm")
        .link(LINK, "/usr/lib/systemd/system/sddm.service");
        assert_eq!(Starter::read(&fs).unwrap().kind(), Some(Kind::Sddm));
        t.remove(LINK)
            .file(
                "/usr/lib/systemd/system/plasmalogin.service",
                "[Service]\nExecStartPre=-/usr/bin/udevadm settle\nExecStart=/usr/bin/plasmalogin\n",
            )
            .exe("/usr/bin/plasmalogin")
            .link(LINK, "/usr/lib/systemd/system/plasmalogin.service");
        assert_eq!(Starter::read(&fs).unwrap().kind(), Some(Kind::Other));
    }

    #[test]
    fn fedora_gdm_reads_its_own_files() {
        let t = tree();
        let gdm = BTreeMap::from([("gdm".to_owned(), "2:50.4-3.fc44".to_owned())]);
        let read = |t: &TempTree| Gdm::read_for(&t.fs(), &gdm, PackageSystem::Rpm).unwrap();
        t.file("/etc/os-release", "ID=fedora\nVERSION_ID=44\n");
        let fedora = read(&t).unwrap();
        assert_eq!(
            (
                fedora.major,
                fedora.ubuntu,
                fedora.config,
                fedora.runtime_path
            ),
            (50, false, GDM_FEDORA_CONFIG, GDM_FEDORA_RUNTIME)
        );
        assert!(fedora.modern() && fedora.has_menu());
        t.file(GDM_FEDORA_CONFIG, "[daemon]\nXorgEnable=false\n")
            .file(GDM_FEDORA_RUNTIME, "[daemon]\nXorgEnable=TRUE\n")
            .file(GDM_RUNTIME, "[daemon]\nXorgEnable=false\n")
            .exe("/usr/bin/X");
        let fedora = read(&t).unwrap();
        let a = fedora.assignment("XorgEnable").unwrap();
        assert_eq!(
            (a.path.as_str(), a.value.as_str()),
            (GDM_FEDORA_RUNTIME, "TRUE")
        );
        assert_eq!(
            fedora.types(&t.fs()).unwrap().unwrap().offered,
            [SessionKind::Wayland, SessionKind::X11]
        );
        // Debian's package name is not Fedora's.
        let gdm3 = BTreeMap::from([("gdm3".to_owned(), "50.4-2".to_owned())]);
        assert!(
            Gdm::read_for(&t.fs(), &gdm3, PackageSystem::Rpm)
                .unwrap()
                .is_none()
        );
        assert_eq!(
            Gdm::read_for(&t.fs(), &gdm3, PackageSystem::Dpkg)
                .unwrap()
                .unwrap()
                .config,
            GDM_DEBIAN_CONFIG
        );
        // Other rpm systems build GDM without X11 and are not modelled.
        t.file("/etc/os-release", "ID=rocky\nID_LIKE=\"rhel fedora\"\n");
        assert!(read(&t).is_none());
    }

    #[test]
    fn gdm_menu_directory_orders() {
        let t = tree();
        let both = [SessionKind::Wayland, SessionKind::X11];
        let gdm = |version: &str| Gdm::read(&t.fs(), &installed(version)).unwrap().unwrap();
        let modern = gdm("50.3-0ubuntu0.2").menu_dirs(SessionKind::Wayland, &both);
        assert_eq!(
            modern,
            [
                "/etc/X11/sessions",
                "/etc/dm/Sessions",
                "/usr/share/gdm/BuiltInSessions",
                "/usr/share/gdm/greeter/xsessions",
                "/usr/local/share/xsessions",
                "/usr/share/xsessions",
                "/usr/share/gdm/greeter/wayland-sessions",
                "/usr/local/share/wayland-sessions",
                "/usr/share/wayland-sessions",
            ]
        );
        assert_eq!(
            gdm("50.3-0ubuntu0.2").menu_dirs(SessionKind::X11, &both),
            modern
        );
        assert_eq!(
            gdm("50.3-0ubuntu0.2").menu_dirs(SessionKind::Wayland, &[SessionKind::Wayland]),
            modern[6..].to_vec()
        );
        let legacy = gdm("48.0-2");
        assert_eq!(
            legacy.menu_dirs(SessionKind::X11, &both),
            [
                "/usr/share/gdm/greeter/xsessions",
                "/usr/share/xsessions",
                "/usr/local/share/xsessions",
                "/etc/X11/sessions",
                "/etc/dm/Sessions",
                "/usr/share/gdm/BuiltInSessions",
                "/usr/share/xsessions",
            ]
        );
        assert_eq!(
            legacy.menu_dirs(SessionKind::Wayland, &both),
            [
                "/usr/share/gdm/greeter/wayland-sessions",
                "/usr/share/wayland-sessions",
                "/usr/local/share/wayland-sessions",
                "/usr/share/wayland-sessions",
            ]
        );
        // 47 is read like 46 and 48; before 46 there is no menu rule.
        assert_eq!(
            gdm("47.2-1").menu_dirs(SessionKind::X11, &both),
            legacy.menu_dirs(SessionKind::X11, &both)
        );
        assert!(gdm("46.2-1ubuntu1").has_menu() && !gdm("45.1-1").has_menu());
    }

    #[test]
    fn gdm_menu_takes_the_earliest_named_copy_and_glib_booleans() {
        let t = tree();
        let fs = t.fs();
        let dirs = [
            "/etc/X11/sessions".to_owned(),
            "/usr/share/xsessions".to_owned(),
        ];
        let early = "/etc/X11/sessions/prism.desktop";
        t.file(
            "/usr/share/xsessions/prism.desktop",
            "[Desktop Entry]\nName=Prism\n",
        )
        .file(early, "[Desktop Entry]\nNoDisplay=true\n");
        let copy = Gdm::menu_copy(&fs, &dirs, "prism").unwrap().unwrap();
        assert_eq!(
            copy.path, "/usr/share/xsessions/prism.desktop",
            "the unnamed copy is skipped"
        );
        assert_eq!(copy.menu_dropped(), None);
        t.file(early, "[Desktop Entry]\nName=Prism\ninvalid assignment\n");
        assert_eq!(
            Gdm::menu_copy(&fs, &dirs, "prism").unwrap().unwrap().path,
            "/usr/share/xsessions/prism.desktop",
            "does not load"
        );
        for (value, dropped) in [
            ("true", true),
            ("TRUE", false),
            ("True", false),
            (" true ", true),
            ("0", false),
            ("", false),
            ("1", true),
            ("yes", false),
            ("false", false),
        ] {
            t.file(
                early,
                &format!("[Desktop Entry]\nName=Prism\nHidden={value}\n"),
            );
            let copy = Gdm::menu_copy(&fs, &dirs, "prism").unwrap().unwrap();
            assert_eq!(copy.path, early);
            assert_eq!(copy.menu_dropped().is_some(), dropped, "{value}");
        }
        t.file(
            early,
            "[Desktop Entry]\nName=Prism\nHidden=1\nNoDisplay=True\n",
        );
        assert_eq!(
            Gdm::menu_copy(&fs, &dirs, "prism")
                .unwrap()
                .unwrap()
                .menu_dropped(),
            Some(("Hidden", "1", 3))
        );
    }

    #[test]
    fn sddm_layers_its_configuration() {
        let t = tree();
        t.file(
            "/usr/lib/sddm/sddm.conf.d/12-server.conf",
            "DisplayServer=x11-user\n[XDisplay]\nServerPath=/opt/seat/X-initial\n",
        )
        .file(
            "/usr/lib/sddm/sddm.conf.d/24-wayland-paths",
            "[WaylandDisplay]\nSessionDir = /sessions/primary , , /sessions/secondary # a comment\n",
        )
        .file(
            "/usr/lib/sddm/sddm.conf.d/.ignored-dirs.conf",
            "[Wayland]\nSessionDir=/sessions/ignored\n",
        )
        .file(
            "/etc/sddm.conf.d/31-server-override.conf",
            "[X11]\nServerPath=/opt/seat/X-final ; kept literally\nSessionDir=\n[unfinished\n",
        )
        .file(
            SDDM_CONF,
            "[General]\nDisplayServer=WAYLAND\n[Users]\nDefaultPath=/opt/seat/bin:relative:/usr/bin\n",
        );
        std::fs::create_dir_all(t.0.path("/etc/sddm.conf.d/43-is-directory.conf")).unwrap();
        let sddm = Sddm::read(&t.fs(), PackageSystem::Dpkg, Some("0.21.0-4")).unwrap();
        let (server, at) = sddm.display_server();
        assert_eq!(server, DisplayServer::Wayland);
        assert_eq!(at.map(|a| (a.path.as_str(), a.line)), Some((SDDM_CONF, 2)));
        let (path, at) = sddm.server_path();
        assert_eq!(path, "/opt/seat/X-final ; kept literally");
        assert_eq!(
            at.map(|a| (a.path.as_str(), a.line)),
            Some(("/etc/sddm.conf.d/31-server-override.conf", 2))
        );
        let (dirs, at) = sddm.session_dirs(SessionKind::Wayland);
        assert_eq!(dirs, ["/sessions/primary", "/sessions/secondary"]);
        assert_eq!(
            at.unwrap().path,
            "/usr/lib/sddm/sddm.conf.d/24-wayland-paths"
        );
        let (dirs, at) = sddm.session_dirs(SessionKind::X11);
        assert!(
            dirs.is_empty() && at.is_some(),
            "explicit empty session directory list"
        );
        assert_eq!(sddm.default_path(), ["/opt/seat/bin", "/usr/bin"]);
    }

    #[test]
    fn sddm_builtin_values_follow_the_family_and_version() {
        let t = tree();
        let debian = Sddm::read(&t.fs(), PackageSystem::Dpkg, None).unwrap();
        assert_eq!(debian.display_server(), (DisplayServer::X11, None));
        assert_eq!(debian.default_path(), ["/bin", "/usr/bin"]);
        assert_eq!(debian.server_path(), (SDDM_SERVER_PATH.to_owned(), None));
        assert_eq!(debian.session_dirs(SessionKind::X11).0, SDDM_X11_DIRS);
        assert_eq!(
            debian.session_dirs(SessionKind::Wayland).0,
            SDDM_WAYLAND_DIRS
        );
        let fedora = Sddm::read(&t.fs(), PackageSystem::Rpm, Some("0.21.0-14.fc44")).unwrap();
        assert_eq!(fedora.display_server().0, DisplayServer::Wayland);
        assert_eq!(
            fedora.default_path(),
            ["/usr/local/bin", "/usr/bin", "/usr/local/sbin", "/usr/sbin"]
        );
        // sddm-x11's file, then a value SDDM does not know.
        t.file(
            "/usr/lib/sddm/sddm.conf.d/x11.conf",
            "[General]\nDisplayServer=x11\n",
        );
        let read = |t: &TempTree| Sddm::read(&t.fs(), PackageSystem::Rpm, None).unwrap();
        assert_eq!(read(&t).display_server().0, DisplayServer::X11);
        t.file(SDDM_CONF, "[General]\nDisplayServer=X11-User\n");
        assert_eq!(read(&t).display_server().0, DisplayServer::X11User);
        t.file(SDDM_CONF, "[General]\nDisplayServer=unknown\n");
        assert_eq!(read(&t).display_server().0, DisplayServer::X11);
        for (system, version, first) in [
            (PackageSystem::Dpkg, Some("0.20.0-3"), SessionKind::X11),
            (
                PackageSystem::Dpkg,
                Some("0.21.0+git20260517-3"),
                SessionKind::Wayland,
            ),
            (
                PackageSystem::Rpm,
                Some("0.20.0-2.fc40"),
                SessionKind::Wayland,
            ),
            (PackageSystem::Dpkg, None, SessionKind::Wayland),
        ] {
            assert_eq!(
                Sddm::read(&t.fs(), system, version).unwrap().type_order()[0],
                first,
                "{version:?}"
            );
        }
    }

    #[test]
    fn sddm_sorts_each_configuration_directory_before_applying_the_next() {
        let t = tree();
        let system = "/usr/lib/sddm/sddm.conf.d/90-seat.conf";
        let site = "/etc/sddm.conf.d/05-seat.conf";
        t.file(
            system,
            "# seat configuration\nDisplayServer=x11-user # local seat\n",
        )
        .file(
            "/usr/lib/sddm/sddm.conf.d/10-seat.conf",
            "[General]\nDisplayServer=x11\n",
        )
        .file(
            "/usr/lib/sddm/sddm.conf.d/.99-seat.conf",
            "[General]\nDisplayServer=wayland\n",
        );
        let read = || {
            let config = Sddm::read(&t.fs(), PackageSystem::Rpm, None).unwrap();
            let (kind, at) = config.display_server();
            let at = at.unwrap();
            (kind, at.path.clone(), at.line)
        };
        assert_eq!(read(), (DisplayServer::X11User, system.to_owned(), 2));
        t.file(site, "[General]\nDisplayServer=wayland\n");
        assert_eq!(read(), (DisplayServer::Wayland, site.to_owned(), 2));
        t.file(SDDM_CONF, "DisplayServer=x11\n");
        assert_eq!(read(), (DisplayServer::X11, SDDM_CONF.to_owned(), 1));
    }

    #[test]
    fn sddm_does_not_treat_unreadable_state_as_empty_state() {
        use std::os::unix::fs::PermissionsExt;

        let t = tree();
        t.file(
            SDDM_STATE,
            "[Last]\nSession=/usr/share/xsessions/regolith-x11.desktop\n",
        );
        let path = t.0.path(SDDM_STATE);
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
        let state = SddmState::read(&t.fs(), &[]).unwrap();
        if std::fs::read(&path).is_err() {
            assert_eq!(state, None);
        } else {
            assert_eq!(state.unwrap().last.unwrap().line, 2);
        }
    }

    #[test]
    fn session_menu_skips_an_unreadable_earlier_copy() {
        use std::os::unix::fs::PermissionsExt;

        let t = tree();
        let local = "/usr/local/share/wayland-sessions";
        let system = "/usr/share/wayland-sessions";
        let early = format!("{local}/granite.desktop");
        let late = format!("{system}/granite.desktop");
        t.file(&early, "[Desktop Entry]\nName=Granite\nHidden=true\n")
            .file(&late, "[Desktop Entry]\nName=Granite\n");
        let path = t.0.path(&early);
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
        let fs = t.fs();
        let dirs = [local.to_owned(), system.to_owned()];
        let copy = Gdm::menu_copy(&fs, &dirs, "granite").unwrap().unwrap();
        if std::fs::read(&path).is_err() {
            assert_eq!(copy.path, late);
            assert!(copy.menu_dropped().is_none());
        } else {
            assert_eq!(copy.path, early);
            assert!(copy.menu_dropped().is_some());
        }
    }

    #[test]
    fn sddm_lists_sessions_in_its_order() {
        let t = tree();
        let fs = t.fs();
        let entry = |extra: &str| format!("[Desktop Entry]\nName=S\nExec=s\n{extra}");
        let local = "/usr/local/share/wayland-sessions";
        let usr = "/usr/share/wayland-sessions";
        t.file(&format!("{local}/README"), &entry(""))
            .file(&format!("{local}/.desktop"), &entry(""))
            .file(&format!("{local}/Fir.desktop"), &entry(""))
            .file(&format!("{local}/cedar.desktop"), "[Desktop Entry]\n")
            .file(
                &format!("{local}/beech.desktop"),
                &entry("NoDisplay=TRUE\n"),
            )
            .file(&format!("{local}/hemlock.desktop"), &entry("Hidden=1\n"))
            .file(&format!("{usr}/cedar.desktop"), &entry(""))
            .file(
                &format!("{usr}/snowcap.desktop"),
                &entry("TryExec=snowcap\n"),
            )
            .file(
                &format!("{usr}/absent.desktop"),
                &entry("TryExec=/usr/bin/unavailable-session\n"),
            )
            .file("/usr/share/xsessions/x11-seat.desktop", &entry(""))
            .exe("/opt/seat/bin/snowcap");
        let listed = |sddm: &Sddm, path: &[String]| -> Vec<(String, String)> {
            sddm.list(&fs, path)
                .unwrap()
                .into_iter()
                .map(|l| (l.name, l.file.path))
                .collect()
        };
        let sddm = Sddm::read(&fs, PackageSystem::Dpkg, Some("0.21.0-4")).unwrap();
        let path = ["/opt/seat/bin".to_owned()];
        let expected: Vec<(String, String)> = [
            ("cedar", format!("{local}/cedar.desktop")),
            ("Fir", format!("{local}/Fir.desktop")),
            ("hemlock", format!("{local}/hemlock.desktop")),
            ("snowcap", format!("{usr}/snowcap.desktop")),
            (
                "x11-seat",
                "/usr/share/xsessions/x11-seat.desktop".to_owned(),
            ),
        ]
        .into_iter()
        .map(|(n, p)| (n.to_owned(), p))
        .collect();
        assert_eq!(listed(&sddm, &path), expected);
        assert!(
            !listed(&sddm, &path[..0])
                .iter()
                .any(|(n, _)| n == "snowcap")
        );
        let old = Sddm::read(&fs, PackageSystem::Dpkg, Some("0.20.0-3")).unwrap();
        assert_eq!(listed(&old, &path)[0].0, "x11-seat");
    }

    #[test]
    fn sddm_autologin_finds_names_suffixes_and_paths() {
        let t = tree();
        let fs = t.fs();
        let wayland = "/usr/share/wayland-sessions/twin-seat.desktop";
        let x11 = "/usr/share/xsessions/twin-seat.desktop";
        t.file(wayland, "[Desktop Entry]\nHidden=true\nExec=wayland-seat\n")
            .file(x11, "[Desktop Entry]\nExec=x11-seat\n")
            .file(
                "/outside-menu/twin-seat.desktop",
                "[Desktop Entry]\nExec=external-seat\n",
            );
        let sddm = Sddm::read(&fs, PackageSystem::Rpm, None).unwrap();
        let found = |sddm: &Sddm, value: &str| {
            sddm.autologin_file(&fs, value)
                .unwrap()
                .map(|f| (f.path, f.exec))
        };
        for value in ["twin-seat", "twin-seat.desktop", wayland] {
            assert_eq!(
                found(&sddm, value),
                Some((wayland.to_owned(), true)),
                "{value}"
            );
        }
        assert_eq!(found(&sddm, x11), Some((x11.to_owned(), true)));
        assert_eq!(found(&sddm, "/outside-menu/twin-seat.desktop"), None);
        assert_eq!(found(&sddm, ""), None);
        let old = Sddm::read(&fs, PackageSystem::Dpkg, Some("0.20.0-3")).unwrap();
        assert_eq!(found(&old, "twin-seat"), Some((x11.to_owned(), true)));
    }

    #[test]
    fn sddm_state_follows_the_sddm_home() {
        let t = tree();
        let fs = t.fs();
        let sddm_user = [User {
            name: "sddm".to_owned(),
            uid: Some(972),
            home: "/var/lib/seat-greeter".to_owned(),
            shell: "/bin/false".to_owned(),
        }];
        assert_eq!(
            SddmState::read(&fs, &[]).unwrap(),
            Some(SddmState {
                path: SDDM_STATE.to_owned(),
                last: None
            })
        );
        t.file(
            SDDM_STATE,
            "[Last]\nSession=/usr/share/wayland-sessions/tamarack.desktop\nUser=deskowner\n",
        );
        let last = SddmState::read(&fs, &[]).unwrap().unwrap().last.unwrap();
        assert_eq!(
            (last.value.as_str(), last.line),
            ("/usr/share/wayland-sessions/tamarack.desktop", 2)
        );
        assert_eq!(
            SddmState::path(&sddm_user),
            "/var/lib/seat-greeter/state.conf"
        );
        assert_eq!(
            SddmState::read(&fs, &sddm_user).unwrap().unwrap().last,
            None
        );
    }

    #[test]
    fn lightdm_builtin_session_follows_the_family() {
        let t = tree();
        assert_eq!(
            LightDm::read_for(&t.fs(), PackageSystem::Rpm)
                .unwrap()
                .user_session(),
            (LIGHTDM_FEDORA_DEFAULT_SESSION.to_owned(), None)
        );
        assert_eq!(
            LightDm::read_for(&t.fs(), PackageSystem::Dpkg)
                .unwrap()
                .user_session()
                .0,
            LIGHTDM_DEFAULT_SESSION
        );
    }
}
