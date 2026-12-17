//! Portal backends: which configuration files xdg-desktop-portal reads in
//! a session and which backend serves each interface.
//!
//! - Backend `.portal` files load from
//!   `~/.local/share/xdg-desktop-portal/portals`,
//!   `/usr/local/share/xdg-desktop-portal/portals` and
//!   `/usr/share/xdg-desktop-portal/portals`; the first directory wins per
//!   backend name.
//! - Configuration directories, in order: `~/.config/xdg-desktop-portal`,
//!   each `XDG_CONFIG_DIRS` entry's `xdg-desktop-portal`,
//!   `/etc/xdg-desktop-portal`, `~/.local/share/xdg-desktop-portal`, each
//!   `XDG_DATA_DIRS` entry's `xdg-desktop-portal`. Each contributes the
//!   first of `<desktop>-portals.conf` (each desktop of the session's
//!   list, lowercased, in order) and `portals.conf` that exists. Every
//!   file found is consulted, in that order.
//! - Per interface, each file in turn: its own key, then, when that names
//!   nothing usable, `default`; the listed backends are tried in order, as
//!   written (blanks around a name are part of it). `none` ends the search with no
//!   backend; `*` takes any backend that qualifies (those whose `UseIn`
//!   names an earlier desktop of the list first, then by name). A backend
//!   qualifies when its `.portal` file exists and lists the interface.
//!   `Settings` takes every qualifying backend of every file.
//! - When the files serve nothing (or there are none), a backend whose
//!   `UseIn` names a desktop of the list serves, in desktop order then by
//!   name; failing that, the `gtk` backend as a last resort.
//! - D-Bus service files play no part in the choice.
//!
//! Those are the rules of xdg-desktop-portal 1.17 and later. The frontend
//! is the installed `xdg-desktop-portal` package; when its version is
//! older than 1.17 (in the package database's own order) the 1.16 rules
//! apply instead, which read no configuration file:
//!
//! - Backends load from `/usr/share/xdg-desktop-portal/portals` only, and
//!   only from files with `DBusName`, `Interfaces` (every entry a valid
//!   interface name under `org.freedesktop.impl.portal.`) and `UseIn`.
//! - They are ordered by the first desktop of the session's list their
//!   `UseIn` names (case ignored; none last), then by file name.
//! - Per interface, the first backend in that order that lists it and
//!   whose `UseIn` names a desktop of the list, the desktops tried in
//!   order; failing that, the first backend that lists it at all.
//!   `Settings` takes every backend that lists it, in that order.
//!
//! The configuration files the 1.17 rules would consult are then kept as
//! ignored.

use std::cmp::Ordering;
use std::collections::BTreeMap;

use super::desktop::{KeyFile, string_list};
use super::{DEFAULT_CONFIG_DIRS, DEFAULT_DATA_DIRS, Inputs, SessionModel};
use crate::installed::PackageSystem;
use crate::rootfs::{FileKind, FsError};
use crate::{rpmdb, version::Version};

/// The frontend's package.
pub const FRONTEND_PACKAGE: &str = "xdg-desktop-portal";

/// The first frontend release that reads configuration files.
pub const CONFIGURATION_RELEASE: &str = "1.17";

/// The one backend directory the 1.16 rules read.
pub const LEGACY_PORTAL_DIR: &str = "/usr/share/xdg-desktop-portal/portals";

/// The interfaces the doctor judges, by their short names.
pub const INTERFACES: [&str; 9] = [
    "FileChooser",
    "AppChooser",
    "Screenshot",
    "ScreenCast",
    "Settings",
    "Secret",
    "Notification",
    "Inhibit",
    "Print",
];

/// The D-Bus prefix of backend interfaces.
pub const PREFIX: &str = "org.freedesktop.impl.portal.";

/// The backend directories after the user's own, in priority order.
pub const SYSTEM_PORTAL_DIRS: [&str; 2] = [
    "/usr/local/share/xdg-desktop-portal/portals",
    "/usr/share/xdg-desktop-portal/portals",
];

/// A backend's `.portal` file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Backend {
    /// The backend's name: the file's base name.
    pub name: String,
    /// The file.
    pub path: String,
    /// `DBusName=`.
    pub dbus_name: Option<String>,
    /// `Interfaces=`, full names.
    pub interfaces: Vec<String>,
    /// `UseIn=`.
    pub use_in: Vec<String>,
}

impl Backend {
    /// Whether the backend implements an interface (short name).
    pub fn implements(&self, interface: &str) -> bool {
        let full = format!("{PREFIX}{interface}");
        self.interfaces.contains(&full)
    }
}

/// A configuration file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    /// The file.
    pub path: String,
    /// The keys of `[preferred]`: each a list and its line.
    pub keys: BTreeMap<String, (Vec<String>, u32)>,
}

/// How an interface got its backend.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Via {
    /// A configuration file's key: the file and line.
    Config(String, u32),
    /// `none` in a configuration file.
    None(String, u32),
    /// A `.portal` file's `UseIn`.
    UseIn,
    /// The last-resort fallback.
    LastResort,
    /// The 1.16 rules.
    Legacy,
    /// Nothing serves it.
    Nothing,
}

/// The choice for one interface.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    /// The backends serving it, in order (only `Settings` has more than
    /// one).
    pub backends: Vec<String>,
    /// How.
    pub via: Via,
    /// The backend names the consulted files list for it (not `none` or
    /// `*`): each file's own key for the interface, or its `default` when
    /// it has none; in order, each with the file and line naming it.
    pub named: Vec<(String, String, u32)>,
}

impl Choice {
    /// The first backend.
    pub fn backend(&self) -> Option<&str> {
        self.backends.first().map(String::as_str)
    }
}

/// The portal frontend.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frontend {
    /// The installed `xdg-desktop-portal` package's version; `None` when it
    /// is not installed.
    pub version: Option<String>,
    /// Whether it reads configuration files: `false` for a release older
    /// than 1.17, whose 1.16 rules then apply.
    pub reads_configuration: bool,
}

impl Frontend {
    /// The root's frontend.
    pub fn of(inputs: &Inputs) -> Frontend {
        let version = inputs
            .installed
            .get(FRONTEND_PACKAGE)
            .filter(|v| !v.is_empty())
            .cloned();
        let legacy = version
            .as_deref()
            .is_some_and(|v| older_than(inputs.system, v, CONFIGURATION_RELEASE));
        Frontend {
            version,
            reads_configuration: !legacy,
        }
    }
}

/// Whether a package version is older than `bound` in the package
/// database's order: rpm's on an rpm system, dpkg's otherwise (where a
/// text dpkg's syntax rejects compares byte by byte).
pub fn older_than(system: PackageSystem, version: &str, bound: &str) -> bool {
    let order = match system {
        PackageSystem::Rpm => rpmdb::evrcmp(version, bound),
        PackageSystem::Dpkg => match (Version::parse(version), Version::parse(bound)) {
            (Ok(a), Ok(b)) => a.cmp(&b),
            _ => version.as_bytes().cmp(bound.as_bytes()),
        },
    };
    order == Ordering::Less
}

/// What the doctor works out about a session's portals.
#[derive(Debug, Clone)]
pub struct Portals {
    /// The configuration files consulted, in order (none under the 1.16
    /// rules).
    pub configs: Vec<Config>,
    /// The backends, by name.
    pub backends: BTreeMap<String, Backend>,
    /// The choice per judged interface.
    pub choices: BTreeMap<&'static str, Choice>,
    /// The frontend.
    pub frontend: Frontend,
    /// Under the 1.16 rules, the configuration files the 1.17 rules would
    /// consult, in order; empty otherwise.
    pub ignored: Vec<String>,
}

impl Portals {
    /// The first configuration file consulted.
    pub fn config(&self) -> Option<&str> {
        self.configs.first().map(|c| c.path.as_str())
    }

    /// Whether no configuration file was found.
    pub fn fallback(&self) -> bool {
        self.configs.is_empty()
    }
}

/// The backends, first directory winning per name.
pub fn backends(inputs: &Inputs) -> Result<BTreeMap<String, Backend>, FsError> {
    let mut dirs: Vec<String> = Vec::new();
    dirs.extend(inputs.in_home(".local/share/xdg-desktop-portal/portals"));
    dirs.extend(SYSTEM_PORTAL_DIRS.iter().map(|d| (*d).to_owned()));
    let mut out = BTreeMap::new();
    for dir in &dirs {
        for file in inputs.fs.read_dir(dir)? {
            let Some(name) = file.strip_suffix(".portal") else {
                continue;
            };
            if out.contains_key(name) {
                continue;
            }
            let path = super::join(dir, &file);
            let Some(bytes) = inputs.fs.read(&path)? else {
                continue;
            };
            let keys = KeyFile::parse_group(&bytes, "portal");
            if !keys.valid {
                continue;
            }
            out.insert(
                name.to_owned(),
                Backend {
                    name: name.to_owned(),
                    path,
                    dbus_name: keys.get("DBusName").map(|e| e.value.trim().to_owned()),
                    interfaces: keys.list("Interfaces").unwrap_or_default(),
                    use_in: keys.list("UseIn").unwrap_or_default(),
                },
            );
        }
    }
    Ok(out)
}

/// The configuration files consulted, in order.
pub fn configs(inputs: &Inputs, model: &SessionModel) -> Result<Vec<Config>, FsError> {
    let mut dirs: Vec<String> = Vec::new();
    dirs.extend(inputs.in_home(".config/xdg-desktop-portal"));
    for dir in model.session_dirs("XDG_CONFIG_DIRS", DEFAULT_CONFIG_DIRS) {
        dirs.push(super::join(&dir, "xdg-desktop-portal"));
    }
    dirs.push("/etc/xdg-desktop-portal".to_owned());
    dirs.extend(inputs.in_home(".local/share/xdg-desktop-portal"));
    for dir in model.session_dirs("XDG_DATA_DIRS", DEFAULT_DATA_DIRS) {
        dirs.push(super::join(&dir, "xdg-desktop-portal"));
    }
    let mut names: Vec<String> = model
        .desktops
        .iter()
        .map(|d| format!("{}-portals.conf", d.to_lowercase()))
        .collect();
    names.push("portals.conf".to_owned());
    let mut out: Vec<Config> = Vec::new();
    for dir in dirs {
        for name in &names {
            let path = super::join(&dir, name);
            if inputs.fs.kind(&path)? != FileKind::File {
                continue;
            }
            if out.iter().all(|c| c.path != path) {
                let bytes = inputs.fs.read(&path)?.unwrap_or_default();
                let file = KeyFile::parse_group(&bytes, "preferred");
                let keys = file
                    .keys
                    .iter()
                    .map(|(k, e)| (k.clone(), (string_list(&e.value), e.line)))
                    .collect();
                out.push(Config { path, keys });
            }
            break;
        }
    }
    Ok(out)
}

/// Works out a session's portals under the rules its frontend follows.
pub fn evaluate(inputs: &Inputs, model: &SessionModel) -> Result<Portals, FsError> {
    let current = evaluate_current(inputs, model)?;
    if current.frontend.reads_configuration {
        return Ok(current);
    }
    let backends = legacy_backends(inputs)?;
    let choices = INTERFACES
        .iter()
        .map(|&iface| (iface, legacy_choose(iface, &backends, &model.desktops)))
        .collect();
    Ok(Portals {
        configs: Vec::new(),
        backends,
        choices,
        ignored: current.configs.iter().map(|c| c.path.clone()).collect(),
        frontend: current.frontend,
    })
}

/// Works out a session's portals under the 1.17 rules, whatever the
/// frontend; `ignored` stays empty.
pub fn evaluate_current(inputs: &Inputs, model: &SessionModel) -> Result<Portals, FsError> {
    let backends = backends(inputs)?;
    let configs = configs(inputs, model)?;
    let choices = INTERFACES
        .iter()
        .map(|&iface| (iface, choose(iface, &configs, &backends, &model.desktops)))
        .collect();
    Ok(Portals {
        configs,
        backends,
        choices,
        frontend: Frontend::of(inputs),
        ignored: Vec::new(),
    })
}

/// Whether a text is a D-Bus interface name: two or more dot-separated
/// elements of ASCII letters, digits and `_`, none starting with a digit,
/// 255 bytes at most.
fn is_interface_name(name: &str) -> bool {
    name.len() <= 255
        && name.contains('.')
        && name.split('.').all(|element| {
            element.bytes().next().is_some_and(|c| !c.is_ascii_digit())
                && element
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'_')
        })
}

/// The backends the 1.16 rules load: the `.portal` files of
/// [`LEGACY_PORTAL_DIR`] with `DBusName`, valid `Interfaces` under
/// [`PREFIX`] and `UseIn`.
pub fn legacy_backends(inputs: &Inputs) -> Result<BTreeMap<String, Backend>, FsError> {
    let mut out = BTreeMap::new();
    for file in inputs.fs.read_dir(LEGACY_PORTAL_DIR)? {
        let Some(name) = file.strip_suffix(".portal") else {
            continue;
        };
        let path = super::join(LEGACY_PORTAL_DIR, &file);
        let Some(bytes) = inputs.fs.read(&path)? else {
            continue;
        };
        let keys = KeyFile::parse_group(&bytes, "portal");
        if !keys.valid {
            continue;
        }
        let dbus_name = keys
            .get("DBusName")
            .map(|e| e.value.trim().to_owned())
            .filter(|n| !n.is_empty());
        let (Some(dbus_name), Some(interfaces), Some(use_in)) =
            (dbus_name, keys.list("Interfaces"), keys.list("UseIn"))
        else {
            continue;
        };
        if !interfaces
            .iter()
            .all(|i| is_interface_name(i) && i.starts_with(PREFIX))
        {
            continue;
        }
        out.insert(
            name.to_owned(),
            Backend {
                name: name.to_owned(),
                path,
                dbus_name: Some(dbus_name),
                interfaces,
                use_in,
            },
        );
    }
    Ok(out)
}

/// The backends in the 1.16 order: the index of the first desktop of the
/// list their `UseIn` names (case ignored; none last), then file name,
/// bytewise.
fn legacy_ordered<'a>(
    backends: &'a BTreeMap<String, Backend>,
    desktops: &[String],
) -> Vec<&'a Backend> {
    let rank = |b: &Backend| {
        desktops
            .iter()
            .position(|d| b.use_in.iter().any(|u| u.eq_ignore_ascii_case(d)))
            .unwrap_or(usize::MAX)
    };
    let file = |b: &Backend| b.path.rsplit('/').next().unwrap_or_default().to_owned();
    let mut all: Vec<&Backend> = backends.values().collect();
    all.sort_by(|a, b| rank(a).cmp(&rank(b)).then_with(|| file(a).cmp(&file(b))));
    all
}

/// The choice for one interface under the 1.16 rules.
pub fn legacy_choose(
    iface: &str,
    backends: &BTreeMap<String, Backend>,
    desktops: &[String],
) -> Choice {
    let ordered: Vec<&Backend> = legacy_ordered(backends, desktops)
        .into_iter()
        .filter(|b| b.implements(iface))
        .collect();
    let chosen: Vec<String> = if iface == "Settings" {
        ordered.iter().map(|b| b.name.clone()).collect()
    } else {
        let by_desktop = desktops.iter().find_map(|d| {
            ordered
                .iter()
                .find(|b| b.use_in.iter().any(|u| u.eq_ignore_ascii_case(d)))
        });
        by_desktop
            .or_else(|| ordered.first())
            .map(|b| vec![b.name.clone()])
            .unwrap_or_default()
    };
    Choice {
        via: if chosen.is_empty() {
            Via::Nothing
        } else {
            Via::Legacy
        },
        backends: chosen,
        named: Vec::new(),
    }
}

/// The backends in the order `*` and the `UseIn` fallback try them: the
/// index of the first desktop of the list their `UseIn` names, then name.
fn ordered<'a>(backends: &'a BTreeMap<String, Backend>, desktops: &[String]) -> Vec<&'a Backend> {
    let rank = |b: &Backend| {
        desktops
            .iter()
            .position(|d| b.use_in.iter().any(|u| u.eq_ignore_ascii_case(d)))
            .unwrap_or(usize::MAX)
    };
    let mut all: Vec<&Backend> = backends.values().collect();
    all.sort_by(|a, b| rank(a).cmp(&rank(b)).then_with(|| a.name.cmp(&b.name)));
    all
}

/// The choice for one interface.
pub fn choose(
    iface: &str,
    configs: &[Config],
    backends: &BTreeMap<String, Backend>,
    desktops: &[String],
) -> Choice {
    let full = format!("{PREFIX}{iface}");
    let gather = iface == "Settings";
    let qualifies = |name: &str| backends.get(name).is_some_and(|b| b.implements(iface));
    let mut chosen: Vec<String> = Vec::new();
    let mut via: Option<Via> = None;
    let mut named = Vec::new();
    'files: for config in configs {
        // The interface's own key, then, when it names nothing usable, the
        // file's `default`.
        let lists = [config.keys.get(&full), config.keys.get("default")];
        let mut served_here = false;
        for (index, (list, line)) in lists.into_iter().flatten().enumerate() {
            if served_here {
                break;
            }
            // What a file names for the interface: its own key's list, or
            // `default` when it has none.
            let naming = index == 0;
            for entry in list {
                match entry.as_str() {
                    "" => {}
                    "none" => {
                        if chosen.is_empty() {
                            via = Some(Via::None(config.path.clone(), *line));
                        }
                        break 'files;
                    }
                    "*" => {
                        for backend in ordered(backends, desktops) {
                            if backend.implements(iface) && !chosen.contains(&backend.name) {
                                served_here = true;
                                chosen.push(backend.name.clone());
                                via.get_or_insert(Via::Config(config.path.clone(), *line));
                                if !gather {
                                    break 'files;
                                }
                            }
                        }
                    }
                    name => {
                        if naming {
                            named.push((name.to_owned(), config.path.clone(), *line));
                        }
                        if qualifies(name) && !chosen.contains(&name.to_owned()) {
                            served_here = true;
                            chosen.push(name.to_owned());
                            via.get_or_insert(Via::Config(config.path.clone(), *line));
                            if !gather {
                                break 'files;
                            }
                        }
                    }
                }
            }
        }
    }
    if let Some(Via::None(..)) = via {
        return Choice {
            backends: chosen,
            via: via.unwrap_or(Via::Nothing),
            named,
        };
    }
    if chosen.is_empty() {
        let ranked = ordered(backends, desktops);
        let matching: Vec<&Backend> = ranked
            .into_iter()
            .filter(|b| {
                b.implements(iface)
                    && desktops
                        .iter()
                        .any(|d| b.use_in.iter().any(|u| u.eq_ignore_ascii_case(d)))
            })
            .collect();
        if !matching.is_empty() {
            let take = if gather { matching.len() } else { 1 };
            chosen = matching.iter().take(take).map(|b| b.name.clone()).collect();
            via = Some(Via::UseIn);
        } else if qualifies("gtk") {
            chosen = vec!["gtk".to_owned()];
            via = Some(Via::LastResort);
        }
    }
    Choice {
        backends: chosen,
        via: via.unwrap_or(Via::Nothing),
        named,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn backend(name: &str, ifaces: &[&str], use_in: &[&str]) -> (String, Backend) {
        (
            name.to_owned(),
            Backend {
                name: name.to_owned(),
                path: format!("/usr/share/xdg-desktop-portal/portals/{name}.portal"),
                dbus_name: None,
                interfaces: ifaces.iter().map(|i| format!("{PREFIX}{i}")).collect(),
                use_in: use_in.iter().map(|u| (*u).to_owned()).collect(),
            },
        )
    }

    fn config(path: &str, keys: &[(&str, &str)]) -> Config {
        Config {
            path: path.to_owned(),
            keys: keys
                .iter()
                .enumerate()
                .map(|(i, (k, v))| {
                    let key = if *k == "default" {
                        (*k).to_owned()
                    } else {
                        format!("{PREFIX}{k}")
                    };
                    (key, (string_list(v), i as u32 + 2))
                })
                .collect(),
        }
    }

    fn installed() -> BTreeMap<String, Backend> {
        [
            backend(
                "gnome",
                &[
                    "FileChooser",
                    "Screenshot",
                    "ScreenCast",
                    "Settings",
                    "AppChooser",
                ],
                &["gnome"],
            ),
            backend(
                "gtk",
                &[
                    "FileChooser",
                    "AppChooser",
                    "Settings",
                    "Inhibit",
                    "Print",
                    "Notification",
                ],
                &["gnome"],
            ),
            backend("wlr", &["Screenshot", "ScreenCast"], &["wlroots", "sway"]),
        ]
        .into_iter()
        .collect()
    }

    fn desktops(list: &str) -> Vec<String> {
        list.split(':').map(str::to_owned).collect()
    }

    #[test]
    fn files_fall_through_and_none_stops() {
        let regolith = config(
            "/usr/share/xdg-desktop-portal/regolith-portals.conf",
            &[
                ("default", "gtk"),
                ("Settings", "gtk;gnome"),
                ("Screenshot", "gnome"),
                ("ScreenCast", "none"),
            ],
        );
        let user = config(
            "/home/user/.config/xdg-desktop-portal/portals.conf",
            &[
                ("default", "kde"),
                ("FileChooser", "none"),
                ("Settings", "gnome"),
            ],
        );
        let x11 = desktops("Regolith:GNOME-Flashback:GNOME");
        let b = installed();
        let pick = |iface| choose(iface, &[user.clone(), regolith.clone()], &b, &x11);
        assert_eq!(pick("FileChooser").backend(), None);
        assert_eq!(pick("AppChooser").backend(), Some("gtk"));
        assert_eq!(pick("Screenshot").backend(), Some("gnome"));
        assert_eq!(pick("ScreenCast").backend(), None);
        assert_eq!(pick("Settings").backends, ["gnome", "gtk"]);
        assert_eq!(pick("AppChooser").named[0].0, "kde");
    }

    #[test]
    fn use_in_and_last_resort() {
        let b = installed();
        let wl = desktops("Regolith-Wayland:GNOME:sway");
        assert_eq!(choose("Screenshot", &[], &b, &wl).backend(), Some("gnome"));
        assert_eq!(choose("Settings", &[], &b, &wl).backends, ["gnome", "gtk"]);
        let foo = desktops("Foo:sway");
        assert_eq!(choose("Screenshot", &[], &b, &foo).backend(), Some("wlr"));
        assert_eq!(choose("FileChooser", &[], &b, &foo).via, Via::LastResort);
        assert_eq!(choose("Secret", &[], &b, &foo).via, Via::Nothing);
        let only_wlr = config("/c", &[("default", "wlr;gtk")]);
        let mut no_wlr = installed();
        no_wlr.remove("wlr");
        let pick = choose("Screenshot", &[only_wlr], &no_wlr, &wl);
        assert_eq!(pick.backend(), Some("gnome"));
        assert_eq!(pick.via, Via::UseIn);
    }

    #[test]
    fn a_files_default_serves_what_its_interface_key_cannot() {
        let user = config("/u", &[("FileChooser", "kde"), ("default", "gnome")]);
        let x11 = desktops("Regolith:GNOME-Flashback:GNOME");
        let pick = choose("FileChooser", &[user], &installed(), &x11);
        assert_eq!(pick.backend(), Some("gnome"));
        let spaced = config("/u", &[("default", "gnome ; gtk ;")]);
        assert_eq!(
            choose("FileChooser", &[spaced], &installed(), &x11).via,
            Via::UseIn
        );
    }

    #[test]
    fn star_prefers_backends_of_earlier_desktops() {
        let star = config("/c", &[("default", "*")]);
        let b = installed();
        let wl = desktops("Regolith-Wayland:sway:GNOME");
        assert_eq!(
            choose("Screenshot", std::slice::from_ref(&star), &b, &wl).backend(),
            Some("wlr")
        );
        assert_eq!(
            choose("FileChooser", &[star], &b, &wl).backend(),
            Some("gnome")
        );
    }

    #[test]
    fn settings_gather_every_backend_and_empty_entries_are_skipped() {
        let b = installed();
        let x11 = desktops("Regolith:GNOME");
        let gathered = choose(
            "Settings",
            &[config("/c", &[("Settings", "*;none")])],
            &b,
            &x11,
        );
        // `*` gathers every backend for Settings; the `none` after it no
        // longer counts.
        assert_eq!(gathered.backends, ["gnome", "gtk"]);
        assert_eq!(gathered.via, Via::Config("/c".into(), 2));
        let skipped = choose(
            "FileChooser",
            &[config("/c", &[("FileChooser", ";gtk")])],
            &b,
            &x11,
        );
        assert_eq!(skipped.backend(), Some("gtk"));
    }

    #[test]
    fn versions_compare_in_the_databases_order() {
        let dpkg = PackageSystem::Dpkg;
        assert!(older_than(dpkg, "1.16.0-2", CONFIGURATION_RELEASE));
        assert!(older_than(dpkg, "1.16.99-1", CONFIGURATION_RELEASE));
        assert!(!older_than(dpkg, "1.17.0-1", CONFIGURATION_RELEASE));
        assert!(!older_than(dpkg, "1:1.16.0-1", CONFIGURATION_RELEASE));
        // Not a string comparison: 1.9 is older, 1.100 is not.
        assert!(older_than(dpkg, "1.9.0-1", CONFIGURATION_RELEASE));
        assert!(!older_than(dpkg, "1.100.0-1", CONFIGURATION_RELEASE));
        let rpm = PackageSystem::Rpm;
        assert!(older_than(rpm, "1.16.0-3.fc38", CONFIGURATION_RELEASE));
        assert!(!older_than(rpm, "1.20.3-1.fc44", CONFIGURATION_RELEASE));
        assert!(!older_than(rpm, "1:1.16.0-1.fc38", CONFIGURATION_RELEASE));
    }

    #[test]
    fn interface_names() {
        assert!(is_interface_name("org.freedesktop.impl.portal.FileChooser"));
        for bad in ["org", "org..x", "org.1x", "org.x-y", ".org.x", "org.x."] {
            assert!(!is_interface_name(bad), "{bad}");
        }
        assert!(!is_interface_name(&format!("a.{}", "b".repeat(254))));
    }

    #[test]
    fn the_1_16_rules() {
        let b = |name: &str, ifaces: &[&str], use_in: &[&str]| backend(name, ifaces, use_in);
        let backends: BTreeMap<String, Backend> = [
            b("gtk", &["FileChooser", "Settings", "Print"], &["gnome"]),
            b("gnome-keyring", &["Secret", "Settings"], &["GNOME"]),
            b("gnome", &["Settings", "Screenshot"], &["gnome"]),
            b("zzz", &["Print", "Inhibit"], &["elsewhere"]),
            b("aaa", &["Inhibit"], &["nowhere"]),
            b("wlr", &["ScreenCast"], &["wlroots", "sway"]),
        ]
        .into_iter()
        .collect();
        let x11 = desktops("Regolith:GNOME-Flashback:GNOME");
        let pick = |iface| legacy_choose(iface, &backends, &x11);
        assert_eq!(pick("FileChooser").backends, ["gtk"]);
        assert_eq!(pick("FileChooser").via, Via::Legacy);
        // UseIn ignores case; ties go by file name, so gnome-keyring.portal
        // comes before gnome.portal.
        assert_eq!(pick("Settings").backends, ["gnome-keyring", "gnome", "gtk"]);
        // A desktop match first, then any backend (not gtk) by file name.
        assert_eq!(pick("Print").backend(), Some("gtk"));
        assert_eq!(pick("Inhibit").backend(), Some("aaa"));
        assert_eq!(pick("ScreenCast").backend(), Some("wlr"));
        assert_eq!(pick("Notification").via, Via::Nothing);
        assert_eq!(pick("Notification").backends, Vec::<String>::new());
        // An earlier desktop wins over a later one.
        let wl = desktops("Regolith-Wayland:sway:GNOME");
        let mut both = backends.clone();
        both.extend([b("wlr2", &["Screenshot"], &["sway"])]);
        assert_eq!(
            legacy_choose("Screenshot", &both, &wl).backend(),
            Some("wlr2")
        );
    }

    #[test]
    fn an_old_frontend_reads_one_directory_and_no_configuration() {
        use super::super::tests::{read_inputs, sway_tree};
        let tree = sway_tree();
        let dir = "/usr/share/xdg-desktop-portal/portals";
        tree.file(
            "/var/lib/dpkg/status",
            "Package: regolith-session-sway\nStatus: install ok installed\nArchitecture: all\nVersion: 1.0\n\nPackage: xdg-desktop-portal\nStatus: install ok installed\nArchitecture: amd64\nVersion: 1.16.0-2\n\n",
        )
        .file(
            &format!("{dir}/gtk.portal"),
            "[portal]\nDBusName=org.freedesktop.impl.portal.desktop.gtk\nInterfaces=org.freedesktop.impl.portal.FileChooser;org.freedesktop.impl.portal.Settings;\nUseIn=gnome\n",
        )
        .file(
            &format!("{dir}/nouse.portal"),
            "[portal]\nDBusName=org.example.nouse\nInterfaces=org.freedesktop.impl.portal.FileChooser;\n",
        )
        .file(
            &format!("{dir}/nobus.portal"),
            "[portal]\nInterfaces=org.freedesktop.impl.portal.FileChooser;\nUseIn=sway\n",
        )
        .file(
            &format!("{dir}/foreign.portal"),
            "[portal]\nDBusName=org.example.foreign\nInterfaces=org.freedesktop.impl.portal.FileChooser;org.example.Other;\nUseIn=sway\n",
        )
        .file(
            &format!("{dir}/bad.portal"),
            "[portal]\nDBusName=org.example.bad\nInterfaces=org.freedesktop.impl.portal.File-Chooser;\nUseIn=sway\n",
        )
        .file(
            "/usr/local/share/xdg-desktop-portal/portals/local.portal",
            "[portal]\nDBusName=org.example.local\nInterfaces=org.freedesktop.impl.portal.FileChooser;\nUseIn=sway\n",
        )
        .file(
            "/home/user/.local/share/xdg-desktop-portal/portals/user.portal",
            "[portal]\nDBusName=org.example.user\nInterfaces=org.freedesktop.impl.portal.FileChooser;\nUseIn=sway\n",
        )
        .file(
            "/usr/share/xdg-desktop-portal/regolith-wayland-portals.conf",
            "[preferred]\ndefault=user\n",
        )
        .file(
            "/home/user/.config/xdg-desktop-portal/portals.conf",
            "[preferred]\ndefault=local\n",
        );
        let inputs = read_inputs(&tree, Some("/home/user"), None);
        let model = super::super::SessionModel::build(&inputs, &super::super::SPECS[1]).unwrap();
        let portals = evaluate(&inputs, &model).unwrap();
        assert_eq!(
            portals.frontend,
            Frontend {
                version: Some("1.16.0-2".to_owned()),
                reads_configuration: false
            }
        );
        assert_eq!(portals.backends.keys().collect::<Vec<_>>(), ["gtk"]);
        assert!(portals.configs.is_empty() && portals.fallback());
        assert_eq!(
            portals.ignored,
            [
                "/home/user/.config/xdg-desktop-portal/portals.conf",
                "/usr/share/xdg-desktop-portal/regolith-wayland-portals.conf"
            ]
        );
        assert_eq!(portals.choices["FileChooser"].backend(), Some("gtk"));
        assert_eq!(portals.choices["Settings"].backends, ["gtk"]);
        // The 1.17 rules on the same tree.
        let current = evaluate_current(&inputs, &model).unwrap();
        assert!(!current.frontend.reads_configuration && current.ignored.is_empty());
        assert_eq!(current.choices["FileChooser"].backend(), Some("local"));
        // 1.17 reads the configuration; without the package the 1.17
        // rules stay too.
        for status in [
            "Package: regolith-session-sway\nStatus: install ok installed\nArchitecture: all\nVersion: 1.0\n\nPackage: xdg-desktop-portal\nStatus: install ok installed\nArchitecture: amd64\nVersion: 1.17.0-1\n\n",
            "Package: regolith-session-sway\nStatus: install ok installed\nArchitecture: all\nVersion: 1.0\n\n",
        ] {
            tree.file("/var/lib/dpkg/status", status);
            let inputs = read_inputs(&tree, Some("/home/user"), None);
            let portals = evaluate(&inputs, &model).unwrap();
            assert!(portals.frontend.reads_configuration);
            assert!(portals.ignored.is_empty());
            assert_eq!(portals.choices["FileChooser"].backend(), Some("local"));
        }
    }

    #[test]
    fn backends_and_configuration_files_from_the_tree() {
        use super::super::tests::{read_inputs, sway_tree};
        let tree = sway_tree();
        tree.file(
            "/home/u/.local/share/xdg-desktop-portal/portals/wlr.portal",
            "[portal]\nDBusName=org.freedesktop.impl.portal.desktop.wlr\nInterfaces=org.freedesktop.impl.portal.Screenshot;\nUseIn=sway\n",
        )
        .file("/usr/share/xdg-desktop-portal/portals/wlr.portal", "[portal]\nInterfaces=\n")
        .file("/usr/share/xdg-desktop-portal/portals/broken.portal", "junk\n")
        .file("/usr/share/xdg-desktop-portal/portals/readme", "")
        .dir("/usr/share/xdg-desktop-portal/portals/dir.portal")
        .file(
            "/usr/share/xdg-desktop-portal/regolith-wayland-portals.conf",
            "[preferred]\ndefault=wlr\n",
        )
        .file("/usr/share/xdg-desktop-portal/portals.conf", "[preferred]\ndefault=gtk\n")
        .file("/usr/local/share/xdg-desktop-portal/portals.conf", "[preferred]\ndefault=gtk\n")
        .file(
            "/usr/share/wayland-sessions/regolith-wayland.desktop",
            "[Desktop Entry]\nDesktopNames=Regolith-Wayland;\n",
        )
        .file("/home/u/.profile", "export XDG_DATA_DIRS=/usr/share:/usr/share:/usr/local/share\n");
        let inputs = read_inputs(&tree, Some("/home/u"), None);
        let model = super::super::SessionModel::build(&inputs, &super::super::SPECS[1]).unwrap();
        let portals = evaluate(&inputs, &model).unwrap();
        assert_eq!(portals.backends.len(), 1);
        let wlr = &portals.backends["wlr"];
        assert_eq!(
            wlr.path,
            "/home/u/.local/share/xdg-desktop-portal/portals/wlr.portal"
        );
        assert_eq!(
            wlr.dbus_name.as_deref(),
            Some("org.freedesktop.impl.portal.desktop.wlr")
        );
        assert_eq!(wlr.use_in, ["sway"]);
        // The desktop's own file first in each directory; a file read once
        // is not read again.
        let paths: Vec<&str> = portals.configs.iter().map(|c| c.path.as_str()).collect();
        assert_eq!(
            paths,
            [
                "/usr/share/xdg-desktop-portal/regolith-wayland-portals.conf",
                "/usr/local/share/xdg-desktop-portal/portals.conf"
            ]
        );
        assert_eq!(portals.config(), Some(paths[0]));
        assert!(!portals.fallback());
        assert_eq!(portals.choices["Screenshot"].backend(), Some("wlr"));
        // Without any file: the fallback.
        let bare = sway_tree();
        let inputs = read_inputs(&bare, Some("/home/u"), None);
        let model = super::super::SessionModel::build(&inputs, &super::super::SPECS[1]).unwrap();
        let portals = evaluate(&inputs, &model).unwrap();
        assert!(portals.fallback());
        assert_eq!(portals.config(), None);
    }
}
