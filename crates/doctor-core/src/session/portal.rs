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

use std::collections::BTreeMap;

use super::desktop::{KeyFile, string_list};
use super::{DEFAULT_CONFIG_DIRS, DEFAULT_DATA_DIRS, Inputs, SessionModel};
use crate::rootfs::{FileKind, FsError};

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

/// What the doctor works out about a session's portals.
#[derive(Debug, Clone)]
pub struct Portals {
    /// The configuration files consulted, in order.
    pub configs: Vec<Config>,
    /// The backends, by name.
    pub backends: BTreeMap<String, Backend>,
    /// The choice per judged interface.
    pub choices: BTreeMap<&'static str, Choice>,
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

/// Works out a session's portals.
pub fn evaluate(inputs: &Inputs, model: &SessionModel) -> Result<Portals, FsError> {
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
    })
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
