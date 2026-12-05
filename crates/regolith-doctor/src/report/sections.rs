//! The report's sections, each collected from the doctor's own models:
//! files under the root, the dpkg database, the settings model and the
//! probes. They serialise as the `sections` object of `report --json`;
//! [`super::text`] prints them as regolith-diagnostic does.

use std::collections::BTreeMap;
use std::io::Read;

use doctor_core::dpkg::{self, Package};
use doctor_core::gsettings::{self, Settings};
use doctor_core::installed::PackageSystem;
use doctor_core::probe::{
    Probes, SESSION_ENVIRONMENT, SYSTEM_UNAME, TRAWL_RESOURCES, X11_RESOURCES, view,
};
use doctor_core::utc::Utc;
use doctor_core::{FileKind, FsError, RootFs, Session};
use serde::ser::SerializeMap;
use serde::{Serialize, Serializer};
use serde_json::Value;

/// Largest file a dump shows.
pub const MAX_DUMP: u64 = 1024 * 1024;

/// The X11 session file.
pub const X11_SESSION: &str = "/usr/share/xsessions/regolith-x11.desktop";
/// The Wayland session file.
pub const WAYLAND_SESSION: &str = "/usr/share/wayland-sessions/regolith-wayland.desktop";

/// The packages section's name patterns (shell globs with `*`).
const PACKAGE_PATTERNS: [&str; 8] = [
    "*regolith*",
    "i3xrocks*",
    "i3-next-workspace",
    "ilia",
    "remontoire",
    "trawl*",
    "libtrawl*",
    "xrescat",
];

/// The i3xrocks configuration directory.
pub const I3XROCKS: &str = "/usr/share/i3xrocks";

/// The schemas of the settings dump, in order; the second member says
/// whether the schema belongs to the i3 block only.
const SCHEMAS: [(&str, bool); 7] = [
    ("org.gnome.desktop.interface", false),
    ("org.gnome.desktop.background", false),
    ("org.gnome.gnome-flashback", true),
    ("org.regolith-linux.ilia", false),
    ("org.gnome.desktop.wm.keybindings", false),
    ("org.gnome.settings-daemon.plugins.media-keys", false),
    ("org.gnome.desktop.wm.preferences", false),
];

/// A map that serialises its entries in the order given.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Ordered<V>(pub Vec<(String, V)>);

impl<V: Serialize> Serialize for Ordered<V> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(self.0.len()))?;
        for (key, value) in &self.0 {
            map.serialize_entry(key, value)?;
        }
        map.end()
    }
}

/// One value per reported session, sway first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PerSession<T> {
    /// The sway session's.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sway: Option<T>,
    /// The i3 session's.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub i3: Option<T>,
}

impl<T> PerSession<T> {
    fn collect(sessions: &[Session], mut f: impl FnMut(Session) -> T) -> Self {
        PerSession {
            sway: sessions.contains(&Session::Sway).then(|| f(Session::Sway)),
            i3: sessions.contains(&Session::I3).then(|| f(Session::I3)),
        }
    }

    /// The values with their sessions, sway first.
    pub fn iter(&self) -> impl Iterator<Item = (Session, &T)> {
        [(Session::Sway, &self.sway), (Session::I3, &self.i3)]
            .into_iter()
            .filter_map(|(s, v)| v.as_ref().map(|v| (s, v)))
    }
}

/// How a file dump went, in the order the cases are decided.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum DumpState {
    /// A readable regular UTF-8 text file of at most 1 MiB.
    Ok,
    /// Nothing, or no regular file, at the path.
    Missing,
    /// The file cannot be read.
    Unreadable,
    /// The bytes are not UTF-8 or contain a NUL.
    NotText,
    /// The file is larger than 1 MiB.
    TooLarge,
}

/// A file dump.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FileDump {
    /// The path inside the root.
    pub path: String,
    /// How it went.
    pub state: DumpState,
    /// The contents, when `state` is `ok`.
    pub text: Option<String>,
}

/// The session lines.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SessionLines {
    /// `XDG_SESSION_TYPE`, when known.
    pub xdg_session_type: Option<String>,
    /// `DESKTOP_SESSION`, when known.
    pub desktop_session: Option<String>,
    /// `regolith-x11` and `regolith-wayland`, for each session file that
    /// exists.
    pub installed: Vec<&'static str>,
}

/// The kernel identity.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, serde::Deserialize)]
pub struct Uname {
    /// Kernel name.
    #[serde(default)]
    pub sysname: String,
    /// Network node name.
    #[serde(default)]
    pub nodename: String,
    /// Kernel release.
    #[serde(default)]
    pub release: String,
    /// Kernel version.
    #[serde(default)]
    pub version: String,
    /// Machine hardware name.
    #[serde(default)]
    pub machine: String,
}

/// The distribution section.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Distribution {
    /// `PRETTY_NAME`, else `NAME` and `VERSION`, else `unknown`.
    pub name: String,
    /// `VERSION_ID`.
    pub version: String,
    /// `VERSION_CODENAME`, else `UBUNTU_CODENAME`.
    pub codename: String,
    /// `ID`.
    pub id: String,
    /// `ID_LIKE`.
    pub id_like: String,
    /// The file read, when one could be.
    pub file: Option<String>,
    /// The dump of that file (of `/etc/os-release` when none was read),
    /// which the text shows after the values.
    #[serde(skip)]
    pub dump: Option<FileDump>,
}

/// One listed package.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PackageLine {
    /// The package name.
    pub name: String,
    /// The architecture, for `Multi-Arch: same` packages.
    pub arch: Option<String>,
    /// The version.
    pub version: String,
    /// The dpkg state, such as `installed` or `unpacked`.
    pub state: String,
}

/// The packages section.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Packages {
    /// The matching packages of a dpkg system; `None` without a dpkg
    /// database or on an rpm system.
    pub dpkg: Option<Vec<PackageLine>>,
    /// The matching packages of an rpm system; `None` without an rpm
    /// database or on a dpkg system, and then left out of the JSON form.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rpm: Option<Vec<PackageLine>>,
    /// The root's package system.
    #[serde(skip)]
    pub system: PackageSystem,
}

/// A source file that mentions Regolith.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SourceFile {
    /// Its path.
    pub path: String,
    /// Its lines but empty and comment lines.
    pub lines: Vec<String>,
}

/// A session's loaded resources.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Loaded {
    /// `trawl.resources` or `x11.resources`.
    pub probe: &'static str,
    /// The probe's status word.
    pub status: &'static str,
    /// The text printed, when the probe answered with one.
    pub text: Option<String>,
}

/// The Xresources section.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Xresources {
    /// The three home files; empty without a home.
    pub files: Vec<FileDump>,
    /// The loaded resources per reported session.
    pub loaded: PerSession<Loaded>,
}

/// The package that installs a window manager.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct InstalledWm {
    /// The package.
    pub package: String,
    /// Its version.
    pub version: String,
}

/// One entry of a directory listing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ListEntry {
    /// The name.
    pub name: String,
    /// The mode as `ls -l` prints it.
    pub mode: String,
    /// The owner's name, or the uid.
    pub owner: String,
    /// The group's name, or the gid.
    pub group: String,
    /// The size in bytes.
    pub size: u64,
    /// The modification time, `YYYY-MM-DD HH:MM` UTC.
    pub mtime: String,
    /// A link's target.
    pub target: Option<String>,
}

/// A directory listing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Listing {
    /// The entries, in byte order of their names.
    Entries(Vec<ListEntry>),
    /// No directory at the path.
    Missing,
    /// The directory cannot be read.
    Unreadable,
}

impl Serialize for Listing {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Listing::Entries(entries) => entries.serialize(serializer),
            Listing::Missing | Listing::Unreadable => serializer.serialize_none(),
        }
    }
}

/// A window manager's section.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Wm {
    /// The package that ships the binary.
    pub installed: Option<InstalledWm>,
    /// The running version, when this is the session the probes talked to.
    pub running: Option<String>,
    /// The root configuration.
    pub config: FileDump,
    /// The user's configuration; `None` without a home.
    pub user_config: Option<FileDump>,
    /// The partials directory.
    pub partials: Listing,
}

/// One schema of the settings dump: key to printed value, or `None` when
/// the schema is not installed.
pub type SchemaDump = Option<Ordered<String>>;

/// Every section after the header, in report order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Sections {
    /// `/etc/regolith/version`.
    pub version: FileDump,
    /// The session lines.
    pub session: SessionLines,
    /// The kernel identity; `None` when the probe did not answer `ok`.
    pub system: Option<Uname>,
    /// The `system.uname` status word, for the placeholder.
    #[serde(skip)]
    pub system_status: &'static str,
    /// `/etc/lsb-release`.
    pub lsb_release: FileDump,
    /// The distribution.
    pub distribution: Distribution,
    /// The Regolith packages.
    pub packages: Packages,
    /// The Regolith package sources.
    pub sources: Vec<SourceFile>,
    /// The Xresources files and loaded resources.
    pub xresources: Xresources,
    /// The window managers.
    pub wm: PerSession<Wm>,
    /// Every path under `/usr/share/i3xrocks`; `None` without it.
    pub i3xrocks: Option<Vec<String>>,
    /// The settings per session.
    pub dconf: PerSession<Ordered<SchemaDump>>,
}

/// What the sections are collected from.
pub struct Inputs<'a> {
    /// The root.
    pub fs: &'a RootFs,
    /// The home, as a path inside the root.
    pub home: Option<&'a str>,
    /// The session answers.
    pub probes: &'a Probes,
    /// The reported sessions, sway first.
    pub sessions: &'a [Session],
    /// The package database's stanzas, when there is one
    /// ([`doctor_core::installed::read_database`]).
    pub packages: Option<&'a [Package]>,
    /// The root's package system.
    pub system: PackageSystem,
}

/// Every section.
pub fn collect(inputs: &Inputs<'_>) -> Result<Sections, FsError> {
    let fs = inputs.fs;
    let (system, system_status) = system(inputs.probes);
    Ok(Sections {
        version: dump(fs, "/etc/regolith/version"),
        session: session_lines(fs, inputs.probes),
        system,
        system_status,
        lsb_release: dump(fs, "/etc/lsb-release"),
        distribution: distribution(fs),
        packages: Packages {
            dpkg: inputs
                .packages
                .filter(|_| inputs.system == PackageSystem::Dpkg)
                .map(package_lines),
            rpm: inputs
                .packages
                .filter(|_| inputs.system == PackageSystem::Rpm)
                .map(package_lines),
            system: inputs.system,
        },
        sources: sources(fs),
        xresources: xresources(inputs),
        wm: wm(inputs),
        i3xrocks: i3xrocks(fs),
        dconf: dconf(inputs)?,
    })
}

/// The file-dump rule.
pub fn dump(fs: &RootFs, path: &str) -> FileDump {
    let (state, text) = match fs.open(path) {
        Ok(None) => (DumpState::Missing, None),
        Err(_) => (DumpState::Unreadable, None),
        Ok(Some(file)) => {
            let mut bytes = Vec::new();
            match file.take(MAX_DUMP + 1).read_to_end(&mut bytes) {
                Err(_) => (DumpState::Unreadable, None),
                Ok(_) if bytes.len() as u64 > MAX_DUMP => (DumpState::TooLarge, None),
                Ok(_) if bytes.contains(&0) => (DumpState::NotText, None),
                Ok(_) => match String::from_utf8(bytes) {
                    Ok(text) => (DumpState::Ok, Some(text)),
                    Err(_) => (DumpState::NotText, None),
                },
            }
        }
    };
    FileDump {
        path: path.to_owned(),
        state,
        text,
    }
}

/// A probe's data as a string; `None` for anything else.
fn string_field(data: Option<&Value>, key: &str) -> Option<String> {
    data?.get(key)?.as_str().map(str::to_owned)
}

fn session_lines(fs: &RootFs, probes: &Probes) -> SessionLines {
    let env = probes.data(SESSION_ENVIRONMENT);
    SessionLines {
        xdg_session_type: string_field(env, "XDG_SESSION_TYPE"),
        desktop_session: string_field(env, "DESKTOP_SESSION"),
        installed: installed_sessions(fs)
            .into_iter()
            .map(|s| match s {
                Session::I3 => "regolith-x11",
                _ => "regolith-wayland",
            })
            .collect(),
    }
}

/// The sessions whose session file exists, i3 first.
pub fn installed_sessions(fs: &RootFs) -> Vec<Session> {
    [(X11_SESSION, Session::I3), (WAYLAND_SESSION, Session::Sway)]
        .into_iter()
        .filter(|(path, _)| matches!(fs.kind(path), Ok(FileKind::File)))
        .map(|(_, s)| s)
        .collect()
}

fn system(probes: &Probes) -> (Option<Uname>, &'static str) {
    let answer = probes.answer(SYSTEM_UNAME);
    let uname = answer
        .data()
        .filter(|d| d.is_object())
        .and_then(|d| serde_json::from_value::<Uname>(d.clone()).ok());
    (uname, answer.status.as_str())
}

fn distribution(fs: &RootFs) -> Distribution {
    let mut read = None;
    for path in doctor_core::os_release::PATHS {
        if let Ok(Some(text)) = fs.read_to_string(path) {
            read = Some((path, doctor_core::os_release::parse(&text)));
            break;
        }
    }
    let fields = read.as_ref().map(|(_, f)| f.clone()).unwrap_or_default();
    // A value that is empty counts as unset, as in regolith-diagnostic.
    let get = |key: &str| fields.get(key).filter(|v| !v.is_empty()).cloned();
    let unknown = || "unknown".to_owned();
    let name = get("PRETTY_NAME").or_else(|| {
        get("NAME").map(|name| match get("VERSION") {
            Some(version) => format!("{name} {version}"),
            None => name,
        })
    });
    let file = read.as_ref().map(|(path, _)| (*path).to_owned());
    Distribution {
        name: name.unwrap_or_else(unknown),
        version: get("VERSION_ID").unwrap_or_else(unknown),
        codename: get("VERSION_CODENAME")
            .or_else(|| get("UBUNTU_CODENAME"))
            .unwrap_or_else(unknown),
        id: get("ID").unwrap_or_else(unknown),
        id_like: get("ID_LIKE").unwrap_or_else(unknown),
        dump: Some(dump(
            fs,
            file.as_deref().unwrap_or(doctor_core::os_release::PATHS[0]),
        )),
        file,
    }
}

/// Whether `name` matches the shell glob `pattern`, whose only wildcard
/// is `*`.
fn glob(pattern: &str, name: &str) -> bool {
    let mut parts = pattern.split('*');
    let first = parts.next().unwrap_or_default();
    let Some(mut rest) = name.strip_prefix(first) else {
        return false;
    };
    let parts: Vec<&str> = parts.collect();
    let Some((last, middle)) = parts.split_last() else {
        return rest.is_empty();
    };
    for part in middle {
        match rest.find(part) {
            Some(at) => rest = &rest[at + part.len()..],
            None => return false,
        }
    }
    rest.len() >= last.len() && rest.ends_with(last)
}

/// The dpkg state of a stanza: the last of the three words of `Status:`.
pub fn state(package: &Package) -> Option<&str> {
    let words: Vec<&str> = package.status.as_deref()?.split_whitespace().collect();
    (words.len() == 3).then(|| words[2])
}

fn package_lines(packages: &[Package]) -> Vec<PackageLine> {
    let mut lines: Vec<PackageLine> = packages
        .iter()
        .filter(|p| PACKAGE_PATTERNS.iter().any(|g| glob(g, &p.name)))
        .filter_map(|p| {
            let state = state(p).filter(|s| !matches!(*s, "config-files" | "not-installed"))?;
            let arch = p
                .architecture
                .as_deref()
                .filter(|a| !a.is_empty() && p.field("Multi-Arch") == Some("same"));
            Some(PackageLine {
                name: p.name.clone(),
                arch: arch.map(str::to_owned),
                version: p.version.clone().unwrap_or_default(),
                state: state.to_owned(),
            })
        })
        .collect();
    lines.sort_by(|a, b| {
        (
            a.name.as_bytes(),
            a.arch.as_deref().unwrap_or("").as_bytes(),
        )
            .cmp(&(
                b.name.as_bytes(),
                b.arch.as_deref().unwrap_or("").as_bytes(),
            ))
    });
    lines
}

/// Whitespace as grep's `[[:space:]]` sees it.
fn is_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\r' | '\x0b' | '\x0c')
}

fn sources(fs: &RootFs) -> Vec<SourceFile> {
    let mut paths = vec!["/etc/apt/sources.list".to_owned()];
    for (dir, suffix) in [
        ("/etc/apt/sources.list.d", ".list"),
        ("/etc/apt/sources.list.d", ".sources"),
        ("/etc/yum.repos.d", ".repo"),
    ] {
        // As the shell's `*` glob: no names starting with a dot.
        let names = fs.read_dir(dir).unwrap_or_default();
        paths.extend(
            names
                .into_iter()
                .filter(|n| n.ends_with(suffix) && !n.starts_with('.'))
                .map(|n| format!("{dir}/{n}")),
        );
    }
    paths
        .into_iter()
        .filter_map(|path| {
            let bytes = fs.read(&path).ok()??;
            let text = String::from_utf8_lossy(&bytes);
            let mentions = text.split('\n').any(|line| {
                let active = line.split(['#', ';']).next().unwrap_or_default();
                active.to_ascii_lowercase().contains("regolith")
            });
            if !mentions {
                return None;
            }
            let body = text.strip_suffix('\n').unwrap_or(&text);
            let lines = body
                .split('\n')
                .filter(|line| {
                    let start = line.trim_start_matches(is_space);
                    !start.is_empty() && !start.starts_with(['#', ';'])
                })
                .map(str::to_owned)
                .collect();
            Some(SourceFile { path, lines })
        })
        .collect()
}

fn home_file(home: &str, rel: &str) -> String {
    format!("{}/{rel}", home.trim_end_matches('/'))
}

fn xresources(inputs: &Inputs<'_>) -> Xresources {
    let files = match inputs.home {
        Some(home) => [
            ".Xresources",
            ".config/regolith3/Xresources",
            ".cache/regolith3/Xresources-generated",
        ]
        .iter()
        .map(|rel| dump(inputs.fs, &home_file(home, rel)))
        .collect(),
        None => Vec::new(),
    };
    let loaded = PerSession::collect(inputs.sessions, |session| {
        let probe = match session {
            Session::Sway => TRAWL_RESOURCES,
            _ => X11_RESOURCES,
        };
        let answer = inputs.probes.answer(probe);
        Loaded {
            probe,
            status: answer.status.as_str(),
            text: answer.data().and_then(Value::as_str).map(str::to_owned),
        }
    });
    Xresources { files, loaded }
}

/// The package whose file list names `binary`, first by name.
fn owner_of(fs: &RootFs, packages: &[Package], binary: &str) -> Option<InstalledWm> {
    let mut present: Vec<&Package> = packages.iter().filter(|p| p.is_present()).collect();
    present.sort_by(|a, b| a.name.cmp(&b.name));
    present.into_iter().find_map(|p| {
        let files = dpkg::read_file_list(fs, p).ok()??;
        files.iter().any(|f| f == binary).then(|| InstalledWm {
            package: p.name.clone(),
            version: p.version.clone().unwrap_or_default(),
        })
    })
}

fn wm(inputs: &Inputs<'_>) -> PerSession<Wm> {
    let fs = inputs.fs;
    let running = view::version(inputs.probes).and_then(|v| v.human_readable);
    PerSession::collect(inputs.sessions, |session| {
        let name = match session {
            Session::Sway => "sway",
            _ => "i3",
        };
        Wm {
            installed: inputs
                .packages
                .and_then(|p| owner_of(fs, p, &format!("/usr/bin/{name}"))),
            running: running
                .clone()
                .filter(|_| inputs.probes.session() == Some(session)),
            config: dump(fs, &format!("/etc/regolith/{name}/config")),
            user_config: inputs.home.map(|home| {
                dump(
                    fs,
                    &home_file(home, &format!(".config/regolith3/{name}/config")),
                )
            }),
            partials: listing(fs, &format!("/usr/share/regolith/{name}/config.d")),
        }
    })
}

/// Id to name from an account file (`passwd` or `group`): the first entry
/// for each id.
fn names(fs: &RootFs, path: &str) -> BTreeMap<u32, String> {
    let mut out = BTreeMap::new();
    let text = fs.read_to_string(path).ok().flatten().unwrap_or_default();
    for line in text.lines() {
        let fields: Vec<&str> = line.split(':').collect();
        let name = fields.first().filter(|name| !name.is_empty());
        if let (Some(name), Some(id)) = (name, fields.get(2).and_then(|i| i.parse().ok())) {
            out.entry(id).or_insert_with(|| (*name).to_owned());
        }
    }
    out
}

/// The ten-character mode `ls -l` prints.
pub fn mode_string(mode: u32) -> String {
    let kind = match mode & 0o170_000 {
        0o140_000 => 's',
        0o120_000 => 'l',
        0o100_000 => '-',
        0o060_000 => 'b',
        0o040_000 => 'd',
        0o020_000 => 'c',
        0o010_000 => 'p',
        _ => '?',
    };
    let bit = |mask: u32, c: char| if mode & mask != 0 { c } else { '-' };
    let special = |exec: u32, special: u32, set: char| match (mode & exec != 0, mode & special != 0)
    {
        (true, true) => set,
        (false, true) => set.to_ascii_uppercase(),
        (true, false) => 'x',
        (false, false) => '-',
    };
    [
        kind,
        bit(0o400, 'r'),
        bit(0o200, 'w'),
        special(0o100, 0o4000, 's'),
        bit(0o040, 'r'),
        bit(0o020, 'w'),
        special(0o010, 0o2000, 's'),
        bit(0o004, 'r'),
        bit(0o002, 'w'),
        special(0o001, 0o1000, 't'),
    ]
    .iter()
    .collect()
}

/// The directory-listing rule.
pub fn listing(fs: &RootFs, dir: &str) -> Listing {
    let entries = match fs.entries(dir) {
        Ok(Some(entries)) => entries,
        Ok(None) => return Listing::Missing,
        Err(_) => return Listing::Unreadable,
    };
    let users = names(fs, "/etc/passwd");
    let groups = names(fs, "/etc/group");
    let name_of = |table: &BTreeMap<u32, String>, id: u32| {
        table.get(&id).cloned().unwrap_or_else(|| id.to_string())
    };
    Listing::Entries(
        entries
            .into_iter()
            .filter(|e| !e.name.starts_with('.'))
            .map(|e| ListEntry {
                mode: mode_string(e.mode),
                owner: name_of(&users, e.uid),
                group: name_of(&groups, e.gid),
                size: e.size,
                mtime: Utc::from_unix(e.mtime).to_minute(),
                target: e.target,
                name: e.name,
            })
            .collect(),
    )
}

/// `/usr/share/i3xrocks` and every path below it, links not followed,
/// in byte order of the paths.
fn i3xrocks(fs: &RootFs) -> Option<Vec<String>> {
    if !matches!(fs.kind(I3XROCKS), Ok(FileKind::Dir)) {
        return None;
    }
    let mut paths = vec![I3XROCKS.to_owned()];
    // A link to the directory is listed but not entered, as `find` does.
    if !fs.is_link(I3XROCKS).unwrap_or(false) {
        let mut pending = vec![I3XROCKS.to_owned()];
        while let Some(dir) = pending.pop() {
            for entry in fs.entries(&dir).ok().flatten().unwrap_or_default() {
                let path = format!("{dir}/{}", entry.name);
                if entry.is_dir() {
                    pending.push(path.clone());
                }
                paths.push(path);
            }
        }
    }
    paths.sort_unstable_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
    Some(paths)
}

fn dconf(inputs: &Inputs<'_>) -> Result<PerSession<Ordered<SchemaDump>>, FsError> {
    let model = Settings::load(inputs.fs, inputs.home)?;
    let infos = gsettings::sessions(inputs.fs)?;
    Ok(PerSession::collect(inputs.sessions, |session| {
        let desktops = infos
            .iter()
            .find(|i| i.session == session)
            .map(|i| i.desktops.clone())
            .unwrap_or_default();
        Ordered(
            SCHEMAS
                .iter()
                .filter(|(_, i3_only)| !i3_only || session == Session::I3)
                .map(|(id, _)| {
                    let dump = model.schema(id).and_then(|schema| {
                        let path = schema.path.as_deref()?;
                        Some(Ordered(
                            schema
                                .keys
                                .iter()
                                .map(|(name, key)| {
                                    let value = model.resolve(schema, path, key, &desktops).value;
                                    (name.clone(), value.print())
                                })
                                .collect(),
                        ))
                    });
                    ((*id).to_owned(), dump)
                })
                .collect(),
        )
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn globs() {
        assert!(glob("*regolith*", "regolith-wm-config"));
        assert!(glob("*regolith*", "xdg-desktop-portal-regolith"));
        assert!(glob("i3xrocks*", "i3xrocks"));
        assert!(glob("ilia", "ilia"));
        assert!(!glob("ilia", "ilia-extra"));
        assert!(glob("libtrawl*", "libtrawldb"));
        assert!(!glob("trawl*", "libtrawldb"));
        assert!(!glob("i3xrocks*", "regolith-i3xrock"));
    }

    #[test]
    fn modes_as_ls_prints_them() {
        assert_eq!(mode_string(0o100_644), "-rw-r--r--");
        assert_eq!(mode_string(0o040_755), "drwxr-xr-x");
        assert_eq!(mode_string(0o120_777), "lrwxrwxrwx");
        assert_eq!(mode_string(0o104_755), "-rwsr-xr-x");
        assert_eq!(mode_string(0o102_644), "-rw-r-Sr--");
        assert_eq!(mode_string(0o041_777), "drwxrwxrwt");
        assert_eq!(mode_string(0o041_776), "drwxrwxrwT");
    }
}
