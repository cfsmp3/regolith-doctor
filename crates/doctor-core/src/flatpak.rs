//! Flatpak installations as files: which installations exist, what they
//! deploy, how a `flatpak run` command picks a deployment, and the
//! permissions an application ends up with once its runtime, its own
//! metadata and the overrides are layered.
//!
//! - The model applies only where the package database has `flatpak`
//!   installed; its version decides one rule (see [`Flatpak::conditional_x11`]).
//! - Installations: the user's `~/.local/share/flatpak` first, then the
//!   system list: the default `/var/lib/flatpak` (or the `Path=` of an
//!   `[Installation "default"]` group) with every `[Installation "<id>"]`
//!   group of `/etc/flatpak/installations.d/*.conf` that has a `Path=`,
//!   sorted by `Priority=` (an integer, 0 when absent), highest first.
//! - A deployment is `<inst>/<kind>/<id>/<arch>/<branch>/active`, present
//!   when its `metadata` is a file. An application's `current` link names
//!   the arch and branch its installation selects; runtimes have none.
//! - Nothing here runs `flatpak`: every fact comes from files.

use std::collections::BTreeMap;

use crate::dpkg;
use crate::installed::{self, PackageSystem};
use crate::rootfs::{FileKind, FsError, RootFs};
use crate::session::desktop::{KeyFile, string_list};
use crate::session::portal::older_than;

/// The package whose presence turns the model on.
pub const PACKAGE: &str = "flatpak";
/// The first release whose `!x11` also clears `fallback-x11`, and whose
/// `fallback-x11` yields X11 only where no Wayland socket exists.
pub const CONDITIONAL_RELEASE: &str = "1.18";
/// The user installation, relative to the home.
pub const USER_DIR: &str = ".local/share/flatpak";
/// The default system installation.
pub const SYSTEM_DIR: &str = "/var/lib/flatpak";
/// Where further system installations are declared.
pub const INSTALLATIONS_D: &str = "/etc/flatpak/installations.d";
/// The branch a reference takes when nothing names one.
pub const DEFAULT_BRANCH: &str = "master";

/// Whether an installation is the user's or a system one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    /// `~/.local/share/flatpak`.
    User,
    /// The default system installation or an `installations.d` one.
    System,
}

/// One installation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Installation {
    /// `user`, `default`, or the id of its `[Installation "<id>"]` group.
    pub id: String,
    /// Its directory inside the root, without a trailing `/`.
    pub path: String,
    /// User or system.
    pub scope: Scope,
    /// Whether it is the default system installation.
    pub default: bool,
    /// Its `Priority=`, 0 when absent.
    pub priority: i64,
}

impl Installation {
    /// `<inst>/app/<id>`.
    pub fn app_dir(&self, id: &str) -> String {
        format!("{}/app/{id}", self.path)
    }

    /// `<inst>/<kind>/<id>/<arch>/<branch>/active`.
    pub fn deployment_dir(&self, kind: &str, id: &str, arch: &str, branch: &str) -> String {
        format!("{}/{kind}/{id}/{arch}/{branch}/active", self.path)
    }

    /// `<inst>/exports/bin/`.
    pub fn exports_bin(&self) -> String {
        format!("{}/exports/bin/", self.path)
    }

    /// A short name for messages: `user`, `system` for the default one,
    /// else the id, each with the directory.
    pub fn describe(&self) -> String {
        match (self.scope, self.default) {
            (Scope::User, _) => format!("the user installation {}", self.path),
            (Scope::System, true) => format!("the default system installation {}", self.path),
            (Scope::System, false) => {
                format!("the system installation {} ({})", self.id, self.path)
            }
        }
    }
}

/// Whether a word can be one component of a deployment path: an id, an
/// arch or a branch.
pub fn is_component(word: &str) -> bool {
    !word.is_empty() && word != "." && word != ".." && !word.contains(['/', '\0'])
}

/// Flatpak's name for a Debian architecture (`amd64` is `x86_64`).
pub fn flatpak_arch(debian: &str) -> String {
    match debian {
        "amd64" => "x86_64",
        "arm64" => "aarch64",
        "armhf" => "arm",
        other => other,
    }
    .to_owned()
}

/// The groups of a key file with the line of each header, in order.
pub fn group_headers(text: &str) -> Vec<(String, u32)> {
    let mut out = Vec::new();
    for (index, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            out.push((name.to_owned(), index as u32 + 1));
        }
    }
    out
}

/// The installed flatpak and its installations.
#[derive(Debug, Clone)]
pub struct Flatpak {
    /// The installed package's version.
    pub version: String,
    /// Whether that version is 1.18 or later in the distribution's own
    /// order: `!x11` then also clears `fallback-x11`, and `fallback-x11`
    /// yields X11 only in a session without a Wayland socket.
    pub conditional_x11: bool,
    /// The root's architecture under Flatpak's name, when known.
    pub native_arch: Option<String>,
    /// The user installation (when there is a home), then the system list
    /// in priority order.
    pub installations: Vec<Installation>,
}

impl Flatpak {
    /// Reads the model; `None` when flatpak is not installed.
    pub fn read(fs: &RootFs, home: Option<&str>) -> Result<Option<Flatpak>, FsError> {
        let system = PackageSystem::of(fs)?;
        let packages = installed::read_database(fs)?.unwrap_or_default();
        let Some(version) = dpkg::installed_version(&packages, PACKAGE) else {
            return Ok(None);
        };
        let native_arch = match system {
            PackageSystem::Dpkg => dpkg::native_architecture(&packages).map(flatpak_arch),
            PackageSystem::Rpm => fs
                .read_to_string("/proc/sys/kernel/arch")?
                .map(|text| text.trim().to_owned())
                .filter(|arch| is_component(arch)),
        };
        Ok(Some(Flatpak {
            version: version.to_owned(),
            conditional_x11: !older_than(system, version, CONDITIONAL_RELEASE),
            native_arch,
            installations: installations(fs, home)?,
        }))
    }

    /// The default system installation.
    pub fn default_system(&self) -> Option<usize> {
        self.installations.iter().position(|i| i.default)
    }

    /// The user installation.
    pub fn user(&self) -> Option<usize> {
        self.installations
            .iter()
            .position(|i| i.scope == Scope::User)
    }

    /// The installations a selection names.
    pub fn selected(&self, selection: &Selection) -> Vec<usize> {
        let all = 0..self.installations.len();
        match selection {
            Selection::All => all.collect(),
            Selection::User => self.user().into_iter().collect(),
            Selection::System => self.default_system().into_iter().collect(),
            Selection::Named(id) => all
                .filter(|&i| {
                    let inst = &self.installations[i];
                    inst.scope == Scope::System && &inst.id == id
                })
                .collect(),
        }
    }

    /// Whether an installation holds `app/<id>` at all.
    pub fn holds(&self, fs: &RootFs, inst: usize, id: &str) -> Result<bool, FsError> {
        Ok(fs.kind(self.installations[inst].app_dir(id))? == FileKind::Dir)
    }

    /// The arch and branch an installation's `current` link names for an
    /// application.
    pub fn current(
        &self,
        fs: &RootFs,
        inst: usize,
        id: &str,
    ) -> Result<Option<(String, String)>, FsError> {
        let link = format!("{}/current", self.installations[inst].app_dir(id));
        let Some(target) = fs.link_target(&link)? else {
            return Ok(None);
        };
        let Some(target) = target.to_str() else {
            return Ok(None);
        };
        let mut parts = target.trim_end_matches('/').split('/');
        match (parts.next(), parts.next(), parts.next()) {
            (Some(arch), Some(branch), None) if is_component(arch) && is_component(branch) => {
                Ok(Some((arch.to_owned(), branch.to_owned())))
            }
            _ => Ok(None),
        }
    }

    /// Whether `<inst>/<kind>/<id>/<arch>/<branch>/active/metadata` is a
    /// file.
    pub fn deployed(
        &self,
        fs: &RootFs,
        inst: usize,
        kind: &str,
        id: &str,
        arch: &str,
        branch: &str,
    ) -> Result<bool, FsError> {
        if ![id, arch, branch].into_iter().all(is_component) {
            return Ok(false);
        }
        let dir = self.installations[inst].deployment_dir(kind, id, arch, branch);
        Ok(fs.kind(format!("{dir}/metadata"))? == FileKind::File)
    }

    /// Whether an application has a deployment at an arch, any branch.
    pub fn arch_deployed(
        &self,
        fs: &RootFs,
        inst: usize,
        id: &str,
        arch: &str,
    ) -> Result<bool, FsError> {
        if !is_component(arch) {
            return Ok(false);
        }
        let dir = format!("{}/{arch}", self.installations[inst].app_dir(id));
        for branch in fs.read_dir(&dir)? {
            if self.deployed(fs, inst, "app", id, arch, &branch)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// The first `current` link for an application, the user installation
    /// first, then the system list in order.
    pub fn first_current(
        &self,
        fs: &RootFs,
        id: &str,
    ) -> Result<Option<(String, String)>, FsError> {
        for inst in 0..self.installations.len() {
            if let Some(found) = self.current(fs, inst, id)? {
                return Ok(Some(found));
            }
        }
        Ok(None)
    }

    /// The installation an absolute exports path belongs to and the
    /// application id it names: `<inst>/exports/bin/<id>`.
    pub fn exports_path(&self, word: &str) -> Option<(usize, String)> {
        self.installations.iter().enumerate().find_map(|(i, inst)| {
            let id = word.strip_prefix(&inst.exports_bin())?;
            is_component(id).then(|| (i, id.to_owned()))
        })
    }

    /// Reads a start command's words (prefixes dropped, quotes removed):
    /// `flatpak run …` or an exports path. `None` when it is neither.
    pub fn parse_start(&self, words: &[String]) -> Option<Start> {
        let program = words.first()?;
        if program.rsplit('/').next() == Some("flatpak") {
            return parse_run(&words[1..]);
        }
        if program.starts_with('/') {
            let (inst, id) = self.exports_path(program)?;
            return Some(Start {
                id,
                selection: Selection::All,
                arch: None,
                branch: None,
                export: Some(inst),
            });
        }
        None
    }

    /// Resolves a start against the installations.
    pub fn resolve(&self, fs: &RootFs, start: &Start) -> Result<Resolution, FsError> {
        let id = start.id.clone();
        let mut arch = start.arch.clone();
        let mut branch = start.branch.clone();
        let selected = self.selected(&start.selection);
        let holders: Vec<usize> = (0..self.installations.len())
            .filter_map(|i| match self.holds(fs, i, &id) {
                Ok(true) => Some(Ok(i)),
                Ok(false) => None,
                Err(e) => Some(Err(e)),
            })
            .collect::<Result<_, _>>()?;
        let mut missing_file = false;
        if let Some(inst) = start.export {
            if holders.contains(&inst) {
                // The wrapper fixes the branch and arch it runs with.
                let wrapper = format!("{}{}", self.installations[inst].exports_bin(), id);
                let fixed = fs
                    .read_to_string(&wrapper)?
                    .and_then(|text| wrapper_start(&text));
                let current = self.current(fs, inst, &id)?;
                if let Some(fixed) = fixed {
                    arch = arch.or(fixed.arch);
                    branch = branch.or(fixed.branch);
                }
                if let Some((a, b)) = current {
                    arch.get_or_insert(a);
                    branch.get_or_insert(b);
                }
            } else {
                missing_file = true;
            }
        }
        if arch.is_none() || branch.is_none() {
            if let Some((a, b)) = self.first_current(fs, &id)? {
                arch.get_or_insert(a);
                branch.get_or_insert(b);
            }
        }
        let arch = arch.unwrap_or_else(|| {
            self.native_arch
                .clone()
                .unwrap_or_else(|| "x86_64".to_owned())
        });
        let branch = branch.unwrap_or_else(|| DEFAULT_BRANCH.to_owned());
        let selected_holds = selected.iter().any(|s| holders.contains(s));
        let outcome = if holders.is_empty() {
            Outcome::Missing
        } else if missing_file || !selected_holds {
            Outcome::OtherInstallation(holders[0])
        } else {
            let mut outcome = Outcome::OtherArch;
            for &inst in &selected {
                if self.arch_deployed(fs, inst, &id, &arch)? {
                    outcome = Outcome::OtherBranch;
                    break;
                }
            }
            for &inst in &selected {
                if self.deployed(fs, inst, "app", &id, &arch, &branch)? {
                    outcome = Outcome::Deployed(inst);
                    break;
                }
            }
            outcome
        };
        Ok(Resolution {
            id,
            arch,
            branch,
            selected,
            outcome,
            missing_file,
        })
    }

    /// Reads a deployment and resolves its runtime; `None` when it is not
    /// present.
    pub fn deployment(
        &self,
        fs: &RootFs,
        inst: usize,
        id: &str,
        arch: &str,
        branch: &str,
    ) -> Result<Option<Deployment>, FsError> {
        if !self.deployed(fs, inst, "app", id, arch, branch)? {
            return Ok(None);
        }
        let dir = self.installations[inst].deployment_dir("app", id, arch, branch);
        let metadata = Metadata::read(fs, &format!("{dir}/metadata"))?.unwrap_or_default();
        let runtime = match metadata.runtime_ref() {
            Some((rid, rarch, rbranch)) => self.runtime(fs, &rid, &rarch, &rbranch)?,
            None => None,
        };
        Ok(Some(Deployment {
            installation: inst,
            id: id.to_owned(),
            arch: arch.to_owned(),
            branch: branch.to_owned(),
            dir,
            metadata,
            runtime,
        }))
    }

    /// A runtime, the user installation first, then the system list.
    pub fn runtime(
        &self,
        fs: &RootFs,
        id: &str,
        arch: &str,
        branch: &str,
    ) -> Result<Option<Runtime>, FsError> {
        for inst in 0..self.installations.len() {
            if self.deployed(fs, inst, "runtime", id, arch, branch)? {
                let dir = self.installations[inst].deployment_dir("runtime", id, arch, branch);
                let metadata = Metadata::read(fs, &format!("{dir}/metadata"))?.unwrap_or_default();
                return Ok(Some(Runtime {
                    installation: inst,
                    id: id.to_owned(),
                    arch: arch.to_owned(),
                    branch: branch.to_owned(),
                    dir,
                    metadata,
                }));
            }
        }
        Ok(None)
    }

    /// Every installed application: each installation's current
    /// deployment of each application it holds, in installation order.
    pub fn installed(&self, fs: &RootFs) -> Result<Vec<Deployment>, FsError> {
        let mut out = Vec::new();
        for inst in 0..self.installations.len() {
            let apps = format!("{}/app", self.installations[inst].path);
            for id in fs.read_dir(&apps)? {
                if !is_component(&id) {
                    continue;
                }
                let Some((arch, branch)) = self.current(fs, inst, &id)? else {
                    continue;
                };
                if let Some(deployment) = self.deployment(fs, inst, &id, &arch, &branch)? {
                    out.push(deployment);
                }
            }
        }
        Ok(out)
    }

    /// Whether an extension is present for any of a point's versions at an
    /// arch: a deployment `runtime/<name>/<arch>/<v>/active` in any
    /// installation, or an unmaintained `extension/<name>/<arch>/<v>/`
    /// directory. Returns the directory found.
    pub fn extension(
        &self,
        fs: &RootFs,
        name: &str,
        arch: &str,
        versions: &[String],
    ) -> Result<Option<String>, FsError> {
        if !is_component(name) || !is_component(arch) {
            return Ok(None);
        }
        for inst in &self.installations {
            for version in versions.iter().filter(|v| is_component(v)) {
                let deployed = inst.deployment_dir("runtime", name, arch, version);
                if fs.kind(&deployed)? == FileKind::Dir {
                    return Ok(Some(deployed));
                }
                let dropped = format!("{}/extension/{name}/{arch}/{version}", inst.path);
                if fs.kind(&dropped)? == FileKind::Dir {
                    return Ok(Some(dropped));
                }
            }
        }
        Ok(None)
    }

    /// The layers of an application's effective context, in order: the
    /// runtime's, the application's, then the overrides that apply to it.
    pub fn layers(&self, fs: &RootFs, deployment: &Deployment) -> Result<Layers, FsError> {
        let mut layers = Vec::new();
        if let Some(runtime) = &deployment.runtime {
            layers.push(Layer::from_metadata(&runtime.metadata));
        }
        layers.push(Layer::from_metadata(&deployment.metadata));
        let overrides_from = layers.len();
        let mut dirs = Vec::new();
        if self.installations[deployment.installation].scope == Scope::System {
            if let Some(default) = self.default_system() {
                dirs.push(self.installations[default].path.clone());
            }
        }
        if let Some(user) = self.user() {
            dirs.push(self.installations[user].path.clone());
        }
        for dir in dirs {
            for name in ["global", deployment.id.as_str()] {
                let path = format!("{dir}/overrides/{name}");
                if let Some(metadata) = Metadata::read(fs, &path)? {
                    layers.push(Layer::from_metadata(&metadata));
                }
            }
        }
        Ok(Layers {
            layers,
            overrides_from,
        })
    }
}

/// The installation list: the user installation, then the system list.
pub fn installations(fs: &RootFs, home: Option<&str>) -> Result<Vec<Installation>, FsError> {
    let mut out = Vec::new();
    if let Some(home) = home {
        out.push(Installation {
            id: "user".to_owned(),
            path: crate::session::join(home, USER_DIR),
            scope: Scope::User,
            default: false,
            priority: 0,
        });
    }
    let mut default = Installation {
        id: "default".to_owned(),
        path: SYSTEM_DIR.to_owned(),
        scope: Scope::System,
        default: true,
        priority: 0,
    };
    let mut declared: Vec<Installation> = Vec::new();
    let mut default_seen = false;
    for name in fs.read_dir(INSTALLATIONS_D)? {
        if !name.ends_with(".conf") {
            continue;
        }
        let Some(bytes) = fs.read(format!("{INSTALLATIONS_D}/{name}"))? else {
            continue;
        };
        let text = String::from_utf8_lossy(&bytes);
        for (group, _) in group_headers(&text) {
            let Some(id) = group
                .strip_prefix("Installation \"")
                .and_then(|rest| rest.strip_suffix('"'))
            else {
                continue;
            };
            let keys = KeyFile::parse_group(&bytes, &group);
            if !keys.valid || id.is_empty() {
                continue;
            }
            let Some(path) = keys.string("Path").and_then(|p| clean_path(&p)) else {
                continue;
            };
            let priority = keys
                .string("Priority")
                .and_then(|p| p.trim().parse::<i64>().ok())
                .unwrap_or(0);
            if id == "default" {
                if !default_seen {
                    default.path = path;
                    default.priority = priority;
                    default_seen = true;
                }
            } else if !declared.iter().any(|i| i.id == id) {
                declared.push(Installation {
                    id: id.to_owned(),
                    path,
                    scope: Scope::System,
                    default: false,
                    priority,
                });
            }
        }
    }
    let mut system = vec![default];
    system.extend(declared);
    system.sort_by_key(|i| std::cmp::Reverse(i.priority));
    out.extend(system);
    Ok(out)
}

/// An absolute path without `.` or `..` parts, trailing `/` dropped.
fn clean_path(path: &str) -> Option<String> {
    let path = path.trim();
    if !path.starts_with('/') || path.split('/').any(|part| part == "." || part == "..") {
        return None;
    }
    let trimmed = path.trim_end_matches('/');
    Some(if trimmed.is_empty() { "/" } else { trimmed }.to_owned())
}

/// Which installations a start searches.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Selection {
    /// No flag: the user installation, then the system list.
    All,
    /// `--user`.
    User,
    /// `--system`: the default system installation alone.
    System,
    /// `--installation=<id>`.
    Named(String),
}

/// A Flatpak start: what a command asks to run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Start {
    /// The application id.
    pub id: String,
    /// The installations searched.
    pub selection: Selection,
    /// An explicit arch.
    pub arch: Option<String>,
    /// An explicit branch (`--branch=` or `//<branch>`).
    pub branch: Option<String>,
    /// For an exports path, the installation the path belongs to.
    pub export: Option<usize>,
}

/// Reads the words after `flatpak`: options before or after `run`, then
/// the application reference. `None` without `run` or a reference.
pub fn parse_run(words: &[String]) -> Option<Start> {
    let mut selection = Selection::All;
    let mut arch = None;
    let mut branch = None;
    let mut subcommand = false;
    let mut index = 0;
    while index < words.len() {
        let word = &words[index];
        index += 1;
        if word.starts_with('-') {
            let (name, inline) = match word.split_once('=') {
                Some((name, value)) => (name, Some(value.to_owned())),
                None => (word.as_str(), None),
            };
            match name {
                "--user" => selection = Selection::User,
                "--system" => selection = Selection::System,
                "--installation" | "--arch" | "--branch" => {
                    let value = match inline {
                        Some(value) => value,
                        None => {
                            let value = words.get(index)?.clone();
                            index += 1;
                            value
                        }
                    };
                    let value = (!value.is_empty()).then_some(value);
                    match name {
                        "--installation" => {
                            selection = Selection::Named(value.unwrap_or_default());
                        }
                        "--arch" => arch = value,
                        _ => branch = value,
                    }
                }
                _ => {}
            }
            continue;
        }
        if !subcommand {
            if word != "run" {
                return None;
            }
            subcommand = true;
            continue;
        }
        let (id, suffix) = match word.split_once("//") {
            Some((id, suffix)) => (id, Some(suffix)),
            None => (word.as_str(), None),
        };
        if !is_component(id) {
            return None;
        }
        if let Some(suffix) = suffix.filter(|s| !s.is_empty()) {
            branch = Some(suffix.to_owned());
        }
        return Some(Start {
            id: id.to_owned(),
            selection,
            arch,
            branch,
            export: None,
        });
    }
    None
}

/// The start an exported wrapper script runs: the first line whose words
/// run `flatpak`.
pub fn wrapper_start(text: &str) -> Option<Start> {
    text.lines().find_map(|line| {
        let words: Vec<String> = crate::wm::lines::split_args(line)
            .iter()
            .map(|w| crate::wm::lines::strip_quotes(w).to_owned())
            .collect();
        let at = words
            .iter()
            .position(|w| w.rsplit('/').next() == Some("flatpak"))?;
        parse_run(&words[at + 1..])
    })
}

/// Where a start lands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// It runs this installation's deployment.
    Deployed(usize),
    /// No installation holds the application.
    Missing,
    /// The selected installations lack it; this one holds it.
    OtherInstallation(usize),
    /// The resolved arch is not deployed in the selected installations.
    OtherArch,
    /// The resolved branch is not deployed at the resolved arch.
    OtherBranch,
}

/// A resolved start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolution {
    /// The application id.
    pub id: String,
    /// The resolved arch.
    pub arch: String,
    /// The resolved branch.
    pub branch: String,
    /// The installations searched, in order.
    pub selected: Vec<usize>,
    /// Where it lands.
    pub outcome: Outcome,
    /// For an exports path: the installation it belongs to lacks the
    /// application, so the path does not exist.
    pub missing_file: bool,
}

impl Resolution {
    /// `app/<id>/<arch>/<branch>`.
    pub fn reference(&self) -> String {
        format!("app/{}/{}/{}", self.id, self.arch, self.branch)
    }
}

/// A key's value and line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    /// The raw value.
    pub value: String,
    /// The 1-based line.
    pub line: u32,
}

/// A metadata or override key file.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Metadata {
    /// The file.
    pub path: String,
    /// Its bytes.
    pub bytes: Vec<u8>,
}

impl Metadata {
    /// Reads a file; `None` when it is not a regular file.
    pub fn read(fs: &RootFs, path: &str) -> Result<Option<Metadata>, FsError> {
        Ok(fs.read(path)?.map(|bytes| Metadata {
            path: path.to_owned(),
            bytes,
        }))
    }

    /// The keys of one group.
    pub fn group(&self, name: &str) -> KeyFile {
        KeyFile::parse_group(&self.bytes, name)
    }

    /// The groups with their header lines.
    pub fn headers(&self) -> Vec<(String, u32)> {
        group_headers(&String::from_utf8_lossy(&self.bytes))
    }

    /// A key of a group with its line.
    pub fn key(&self, group: &str, key: &str) -> Option<Line> {
        self.group(group).get(key).map(|entry| Line {
            value: entry.value.clone(),
            line: entry.line,
        })
    }

    /// `runtime=<id>/<arch>/<branch>` of `[Application]`.
    pub fn runtime_ref(&self) -> Option<(String, String, String)> {
        let value = self.group("Application").string("runtime")?;
        let mut parts = value.trim().split('/');
        match (parts.next(), parts.next(), parts.next(), parts.next()) {
            (Some(id), Some(arch), Some(branch), None)
                if [id, arch, branch].into_iter().all(is_component) =>
            {
                Some((id.to_owned(), arch.to_owned(), branch.to_owned()))
            }
            _ => None,
        }
    }

    /// The `sockets=` line of `[Context]`.
    pub fn sockets(&self) -> Option<Line> {
        self.key("Context", "sockets")
    }

    /// The extension points declared by `[Extension <name>]` groups whose
    /// name ends with `suffix`, in order; `branch` stands in when a group
    /// names no version.
    pub fn extension_points(&self, suffix: &str, branch: &str) -> Vec<Point> {
        let mut out: Vec<Point> = Vec::new();
        for (group, line) in self.headers() {
            let Some(name) = group.strip_prefix("Extension ") else {
                continue;
            };
            if !name.ends_with(suffix) || out.iter().any(|p| p.name == name) {
                continue;
            }
            let keys = self.group(&group);
            let mut versions = keys.list("versions").unwrap_or_default();
            versions.retain(|v| !v.trim().is_empty());
            if versions.is_empty() {
                versions = keys
                    .string("version")
                    .filter(|v| !v.trim().is_empty())
                    .map(|v| vec![v])
                    .unwrap_or_else(|| vec![branch.to_owned()]);
            }
            out.push(Point {
                name: name.to_owned(),
                line,
                versions: versions.into_iter().map(|v| v.trim().to_owned()).collect(),
            });
        }
        out
    }
}

/// An extension point a runtime declares.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Point {
    /// Its name, such as `org.gtk.Gtk3theme`.
    pub name: String,
    /// The line of its `[Extension …]` header.
    pub line: u32,
    /// Its versions: `versions=`, else `version=`, else the runtime's
    /// branch.
    pub versions: Vec<String>,
}

/// A runtime deployment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Runtime {
    /// The installation it was found in.
    pub installation: usize,
    /// Its id.
    pub id: String,
    /// Its arch.
    pub arch: String,
    /// Its branch.
    pub branch: String,
    /// `<inst>/runtime/<id>/<arch>/<branch>/active`.
    pub dir: String,
    /// Its metadata.
    pub metadata: Metadata,
}

/// An application deployment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Deployment {
    /// The installation it is in.
    pub installation: usize,
    /// The application id.
    pub id: String,
    /// Its arch.
    pub arch: String,
    /// Its branch.
    pub branch: String,
    /// `<inst>/app/<id>/<arch>/<branch>/active`.
    pub dir: String,
    /// Its metadata.
    pub metadata: Metadata,
    /// Its runtime, when one is deployed.
    pub runtime: Option<Runtime>,
}

impl Deployment {
    /// The deciding `sockets=` line: the application's own, else the
    /// runtime's, with the file it is in.
    pub fn sockets_line(&self) -> Option<(String, Line)> {
        if let Some(line) = self.metadata.sockets() {
            return Some((self.metadata.path.clone(), line));
        }
        let runtime = self.runtime.as_ref()?;
        runtime
            .metadata
            .sockets()
            .map(|line| (runtime.metadata.path.clone(), line))
    }
}

/// One layer of an effective context.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Layer {
    /// The file.
    pub path: String,
    /// `[Context] sockets=`.
    pub sockets: Option<Line>,
    /// `[Context] filesystems=`.
    pub filesystems: Option<Line>,
    /// `[Session Bus Policy]`, each name with its policy and line.
    pub bus: Vec<(String, Line)>,
    /// `[Environment]`, each variable with its value and line.
    pub environment: Vec<(String, Line)>,
}

impl Layer {
    /// The layer a metadata or override file makes.
    pub fn from_metadata(metadata: &Metadata) -> Layer {
        let entries = |group: &str| -> Vec<(String, Line)> {
            metadata
                .group(group)
                .keys
                .iter()
                .map(|(key, entry)| {
                    (
                        key.clone(),
                        Line {
                            value: entry.value.trim().to_owned(),
                            line: entry.line,
                        },
                    )
                })
                .collect()
        };
        Layer {
            path: metadata.path.clone(),
            sockets: metadata.key("Context", "sockets"),
            filesystems: metadata.key("Context", "filesystems"),
            bus: entries("Session Bus Policy"),
            environment: entries("Environment"),
        }
    }
}

/// An application's layers, in order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Layers {
    /// Runtime, application, then the overrides.
    pub layers: Vec<Layer>,
    /// The index of the first override layer.
    pub overrides_from: usize,
}

/// The display sockets.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Sockets {
    /// `x11`.
    pub x11: bool,
    /// `fallback-x11`.
    pub fallback: bool,
    /// `wayland`.
    pub wayland: bool,
}

impl Sockets {
    /// Whether any display socket is set.
    pub fn any(self) -> bool {
        self.x11 || self.fallback || self.wayland
    }

    /// Whether an application with these sockets gets a display: in sway
    /// (`sway`) or i3, with or without an X display, under the 1.18 rules
    /// or the earlier ones.
    pub fn display(self, sway: bool, x_display: bool, conditional: bool) -> bool {
        let wayland = self.wayland && sway;
        let x11 = x_display
            && if conditional {
                self.x11 || (self.fallback && !sway)
            } else if self.fallback {
                !wayland
            } else {
                self.x11
            };
        wayland || x11
    }
}

/// A value of the effective context with the layer that set it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Setting {
    /// The value.
    pub value: String,
    /// The file.
    pub path: String,
    /// The line.
    pub line: u32,
}

/// An effective context.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Effective {
    /// The socket bits that are set.
    pub sockets: BTreeMap<String, bool>,
    /// The filesystem entries that are set, by name without a `:mode`
    /// suffix.
    pub filesystems: BTreeMap<String, bool>,
    /// The session bus policies.
    pub bus: BTreeMap<String, Setting>,
    /// The environment.
    pub environment: BTreeMap<String, Setting>,
    /// For each layer whose `sockets=` line changed a display socket, its
    /// index.
    pub display_changes: Vec<usize>,
}

impl Effective {
    /// The display sockets.
    pub fn display_sockets(&self) -> Sockets {
        let bit = |name: &str| self.sockets.get(name).copied().unwrap_or(false);
        Sockets {
            x11: bit("x11"),
            fallback: bit("fallback-x11"),
            wayland: bit("wayland"),
        }
    }

    /// Whether a filesystem entry is set.
    pub fn filesystem(&self, name: &str) -> bool {
        self.filesystems.get(name).copied().unwrap_or(false)
    }

    /// Whether the session bus policy lets the application talk to or own
    /// a name.
    pub fn bus_grant(&self, name: &str) -> bool {
        self.bus
            .get(name)
            .is_some_and(|s| s.value == "talk" || s.value == "own")
    }
}

/// A filesystem entry without its `:ro`, `:rw` or `:create` suffix, and
/// without a trailing `/`.
pub fn filesystem_name(entry: &str) -> &str {
    let name = match entry.rsplit_once(':') {
        Some((name, "ro" | "rw" | "create")) => name,
        _ => entry,
    };
    if name.len() > 1 {
        name.trim_end_matches('/')
    } else {
        name
    }
}

/// Layers the effective context: each `sockets=` or `filesystems=` entry
/// sets its bit, a `!` entry clears it, and bits a layer does not name
/// keep their value; under the 1.18 rules (`conditional`) `!x11` also
/// clears `fallback-x11`. A bus name's later policy replaces the earlier
/// one (`none` withdraws it); the last layer setting a variable wins.
pub fn merge(layers: &[Layer], conditional: bool) -> Effective {
    let mut out = Effective::default();
    for (index, layer) in layers.iter().enumerate() {
        if let Some(sockets) = &layer.sockets {
            let before = out.display_sockets();
            for entry in string_list(&sockets.value) {
                let entry = entry.trim();
                let (set, name) = match entry.strip_prefix('!') {
                    Some(name) => (false, name),
                    None => (true, entry),
                };
                if name.is_empty() {
                    continue;
                }
                out.sockets.insert(name.to_owned(), set);
                if !set && conditional && name == "x11" {
                    out.sockets.insert("fallback-x11".to_owned(), false);
                }
            }
            if out.display_sockets() != before {
                out.display_changes.push(index);
            }
        }
        if let Some(filesystems) = &layer.filesystems {
            for entry in string_list(&filesystems.value) {
                let entry = entry.trim();
                let (set, name) = match entry.strip_prefix('!') {
                    Some(name) => (false, name),
                    None => (true, entry),
                };
                let name = filesystem_name(name);
                if !name.is_empty() {
                    out.filesystems.insert(name.to_owned(), set);
                }
            }
        }
        for (name, policy) in &layer.bus {
            if policy.value == "none" {
                out.bus.remove(name);
            } else {
                out.bus.insert(
                    name.clone(),
                    Setting {
                        value: policy.value.clone(),
                        path: layer.path.clone(),
                        line: policy.line,
                    },
                );
            }
        }
        for (name, value) in &layer.environment {
            out.environment.insert(
                name.clone(),
                Setting {
                    value: value.value.clone(),
                    path: layer.path.clone(),
                    line: value.line,
                },
            );
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempTree;

    const HOME: &str = "/home/user";
    const USER: &str = "/home/user/.local/share/flatpak";

    fn status(version: &str, arch: &str) -> String {
        format!(
            "Package: dpkg\nStatus: install ok installed\nArchitecture: {arch}\nVersion: 1.23-1\n\n\
             Package: flatpak\nStatus: install ok installed\nArchitecture: {arch}\nVersion: {version}\n"
        )
    }

    fn tree(version: &str) -> TempTree {
        let tree = TempTree::new();
        tree.file("/etc/os-release", "ID=debian\nVERSION_ID=13\n")
            .file("/var/lib/dpkg/status", status(version, "amd64"))
            .dir(HOME);
        tree
    }

    fn app(tree: &TempTree, inst: &str, id: &str, arch: &str, branch: &str, sockets: &str) {
        let dir = format!("{inst}/app/{id}/{arch}/{branch}");
        tree.file(
            &format!("{dir}/c1/metadata"),
            format!(
                "[Application]\nname={id}\nruntime=org.example.Platform/{arch}/1\n\n[Context]\nsockets={sockets}\n"
            ),
        )
        .link(&format!("{dir}/active"), "c1");
    }

    fn current(tree: &TempTree, inst: &str, id: &str, arch: &str, branch: &str) {
        tree.link(
            &format!("{inst}/app/{id}/current"),
            format!("{arch}/{branch}"),
        );
    }

    fn model(tree: &TempTree) -> (RootFs, Flatpak) {
        let fs = RootFs::new(tree.root()).unwrap();
        let flatpak = Flatpak::read(&fs, Some(HOME)).unwrap().unwrap();
        (fs, flatpak)
    }

    #[test]
    fn a_fedora_installation_reads_the_kernel_architecture() {
        use crate::testutil::{Rpm, rpm_database};

        let tree = TempTree::new();
        tree.file("/etc/os-release", "ID=fedora\n")
            .file(
                "/usr/lib/sysimage/rpm/rpmdb.sqlite",
                rpm_database(&[Rpm::new("flatpak")]),
            )
            .file("/proc/sys/kernel/arch", "aarch64\n");
        let (fs, flatpak) = model(&tree);
        assert_eq!(flatpak.native_arch.as_deref(), Some("aarch64"));
        tree.file("/proc/sys/kernel/arch", "malformed/arch\n");
        let flatpak = Flatpak::read(&fs, None).unwrap().unwrap();
        assert_eq!(flatpak.native_arch, None);
        assert_eq!(flatpak.user(), None);
        let start = parse_run(&words("run org.example.App")).unwrap();
        assert_eq!(flatpak.resolve(&fs, &start).unwrap().arch, "x86_64");
    }

    #[test]
    fn malformed_and_stale_deployments_are_ignored() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;

        let tree = tree("1.18.0");
        tree.link(
            &format!("{USER}/app/org.example.Invalid/current"),
            "x86_64/stable/extra",
        )
        .link(
            &format!("{USER}/app/org.example.Encoding/current"),
            OsStr::from_bytes(b"x86_64/\xff"),
        )
        .link(
            &format!("{USER}/app/org.example.Stale/current"),
            "x86_64/stable",
        )
        .dir(&format!("{USER}/app/org.example.Stale/x86_64/stable"));
        app(
            &tree,
            USER,
            "org.example.Healthy",
            "x86_64",
            "stable",
            "x11;",
        );
        current(&tree, USER, "org.example.Healthy", "x86_64", "stable");
        let (fs, flatpak) = model(&tree);
        assert_eq!(
            flatpak.current(&fs, 0, "org.example.Invalid").unwrap(),
            None
        );
        assert_eq!(
            flatpak.current(&fs, 0, "org.example.Encoding").unwrap(),
            None
        );
        assert!(
            flatpak
                .deployment(&fs, 0, "org.example.Stale", "x86_64", "stable")
                .unwrap()
                .is_none()
        );
        assert!(
            !flatpak
                .arch_deployed(&fs, 0, "org.example.Stale", "x86_64")
                .unwrap()
        );
        assert!(
            !flatpak
                .arch_deployed(&fs, 0, "org.example.Stale", "..")
                .unwrap()
        );
        assert!(
            !flatpak
                .deployed(&fs, 0, "app", "org.example.Stale", "x86_64", "..")
                .unwrap()
        );
        assert_eq!(
            flatpak
                .extension(&fs, "../theme", "x86_64", &["1".into()])
                .unwrap(),
            None
        );
        let installed = flatpak.installed(&fs).unwrap();
        assert_eq!(installed.len(), 1);
        assert_eq!(installed[0].id, "org.example.Healthy");
    }

    #[test]
    fn an_exported_wrapper_fixes_the_arch_and_branch_before_current() {
        let tree = tree("1.18.0");
        let id = "org.example.App";
        app(&tree, SYSTEM_DIR, id, "x86_64", "stable", "x11;");
        app(&tree, SYSTEM_DIR, id, "aarch64", "beta", "wayland;");
        current(&tree, SYSTEM_DIR, id, "x86_64", "stable");
        let wrapper = format!("{SYSTEM_DIR}/exports/bin/{id}");
        tree.file(
            &wrapper,
            format!("#!/bin/sh\nexec /usr/bin/flatpak run --arch=aarch64 --branch=beta {id}\n"),
        );
        let (fs, flatpak) = model(&tree);
        let start = flatpak.parse_start(&words(&wrapper)).unwrap();
        let result = flatpak.resolve(&fs, &start).unwrap();
        assert_eq!(result.outcome, Outcome::Deployed(1));
        assert_eq!(result.reference(), "app/org.example.App/aarch64/beta");
        tree.file(&wrapper, "#!/bin/sh\n");
        let result = flatpak.resolve(&fs, &start).unwrap();
        assert_eq!(result.outcome, Outcome::Deployed(1));
        assert_eq!(result.reference(), "app/org.example.App/x86_64/stable");
    }

    #[test]
    fn installation_files_ignore_unusable_entries_and_keep_first_declarations() {
        let tree = tree("1.18.0");
        let dir = "/etc/flatpak/installations.d";
        tree.file(
            &format!("{dir}/README"),
            "[Installation \"ignored\"]\nPath=/elsewhere\n",
        )
        .dir(&format!("{dir}/folder.conf"))
        .file(
            &format!("{dir}/10-installations.conf"),
            "[Other group]\nPath=/other\n\
                 [Installation \"\"]\nPath=/missing-id\n\
                 [Installation \"relative\"]\nPath=relative\n\
                 [Installation \"default\"]\nPath=/default\n\
                 [Installation \"external\"]\nPath=/external/\nPriority=3\n",
        )
        .file(
            &format!("{dir}/20-duplicates.conf"),
            "[Installation \"default\"]\nPath=/duplicate\n\
                 [Installation \"external\"]\nPath=/alternate\n",
        );
        let (_, flatpak) = model(&tree);
        assert_eq!(flatpak.installations.len(), 3);
        assert_eq!(
            flatpak.installations[1].describe(),
            "the system installation external (/external)"
        );
        assert_eq!(flatpak.installations[2].path, "/default");
    }

    #[test]
    fn a_runtime_can_supply_the_display_socket_and_its_origin() {
        let tree = tree("1.18.0");
        let id = "org.example.App";
        let dir = format!("{USER}/app/{id}/x86_64/stable");
        let runtime = format!("{USER}/runtime/org.example.Platform/x86_64/1");
        tree.file(
            &format!("{dir}/c1/metadata"),
            "[Application]\nruntime=org.example.Platform/x86_64/1\n",
        )
        .link(&format!("{dir}/active"), "c1")
        .file(
            &format!("{runtime}/c1/metadata"),
            "[Context]\nsockets=wayland;\n",
        )
        .link(&format!("{runtime}/active"), "c1");
        let (fs, flatpak) = model(&tree);
        let deployment = flatpak
            .deployment(&fs, 0, id, "x86_64", "stable")
            .unwrap()
            .unwrap();
        let (path, socket) = deployment.sockets_line().unwrap();
        assert_eq!(path, format!("{runtime}/active/metadata"));
        assert_eq!(socket.value, "wayland;");
        assert_eq!(socket.line, 2);
        tree.file(
            &format!("{dir}/c1/metadata"),
            "[Application]\nruntime=org.example.Platform/x86_64\n",
        );
        let deployment = flatpak
            .deployment(&fs, 0, id, "x86_64", "stable")
            .unwrap()
            .unwrap();
        assert!(deployment.runtime.is_none());
    }

    #[test]
    fn malformed_start_arguments_and_empty_permission_tokens_are_ignored() {
        assert!(parse_run(&words("run invalid/ref")).is_none());
        assert_eq!(filesystem_name("/:ro"), "/");
        let layer = Layer {
            sockets: Some(Line {
                value: "!;x11;".into(),
                line: 1,
            }),
            filesystems: Some(Line {
                value: "!;/:ro;".into(),
                line: 2,
            }),
            ..Layer::default()
        };
        let context = merge(&[layer], true);
        assert_eq!(context.sockets, BTreeMap::from([("x11".into(), true)]));
        assert!(context.filesystem("/"));
    }

    fn words(command: &str) -> Vec<String> {
        crate::wm::program_words(command)
    }

    #[test]
    fn the_package_turns_the_model_on_and_its_version_splits_the_rules() {
        let tree = TempTree::new();
        tree.file("/etc/os-release", "ID=debian\n").file(
            "/var/lib/dpkg/status",
            "Package: dpkg\nStatus: install ok installed\nArchitecture: arm64\nVersion: 1\n",
        );
        let fs = RootFs::new(tree.root()).unwrap();
        assert!(Flatpak::read(&fs, Some(HOME)).unwrap().is_none());
        for (version, conditional) in [
            ("1.14.6-1ubuntu0.1", false),
            ("1.16.6-1~deb13u4", false),
            ("1.18.0-1", true),
            ("1.19.2-1", true),
        ] {
            let (_, flatpak) = model(&tree_with(version, "arm64"));
            assert_eq!(flatpak.conditional_x11, conditional, "{version}");
            assert_eq!(flatpak.native_arch.as_deref(), Some("aarch64"));
        }
    }

    fn tree_with(version: &str, arch: &str) -> TempTree {
        let tree = TempTree::new();
        tree.file("/etc/os-release", "ID=debian\n")
            .file("/var/lib/dpkg/status", status(version, arch))
            .dir(HOME);
        tree
    }

    #[test]
    fn fedora_versions_compare_with_rpm_order() {
        assert!(!older_than(
            PackageSystem::Rpm,
            "1.19.0^really1.18.2-1.fc45",
            CONDITIONAL_RELEASE
        ));
        assert!(!older_than(
            PackageSystem::Rpm,
            "1.18.6-1.fc44",
            CONDITIONAL_RELEASE
        ));
        assert!(older_than(
            PackageSystem::Rpm,
            "1.16.6-1.fc42",
            CONDITIONAL_RELEASE
        ));
    }

    #[test]
    fn debian_architectures_map_to_flatpak_names() {
        assert_eq!(flatpak_arch("amd64"), "x86_64");
        assert_eq!(flatpak_arch("arm64"), "aarch64");
        assert_eq!(flatpak_arch("i386"), "i386");
        assert_eq!(flatpak_arch("armhf"), "arm");
        assert_eq!(flatpak_arch("riscv64"), "riscv64");
    }

    #[test]
    fn installations_are_ordered_by_priority_after_the_user() {
        let tree = tree("1.16.6-1");
        tree.file(
            "/etc/flatpak/installations.d/extra.conf",
            "[Installation \"extra\"]\nPath=/srv/flatpak/\nPriority=5\n",
        )
        .file(
            "/etc/flatpak/installations.d/low.conf",
            "[Installation \"low\"]\nPath=/srv/low\n",
        )
        .file(
            "/etc/flatpak/installations.d/broken.conf",
            "[Installation \"nopath\"]\nDisplayName=x\n",
        );
        let (_, flatpak) = model(&tree);
        let paths: Vec<&str> = flatpak
            .installations
            .iter()
            .map(|i| i.path.as_str())
            .collect();
        assert_eq!(paths, [USER, "/srv/flatpak", SYSTEM_DIR, "/srv/low"]);
        tree.file(
            "/etc/flatpak/installations.d/default.conf",
            "[Installation \"default\"]\nPath=/srv/default\nPriority=25\n",
        );
        let (_, flatpak) = model(&tree);
        let paths: Vec<&str> = flatpak
            .installations
            .iter()
            .map(|i| i.path.as_str())
            .collect();
        assert_eq!(paths, [USER, "/srv/default", "/srv/flatpak", "/srv/low"]);
        assert_eq!(flatpak.default_system(), Some(1));
    }

    #[test]
    fn start_lines_take_options_in_both_forms_around_run() {
        let root = tree("1");
        let fs = RootFs::new(root.root()).unwrap();
        let flatpak = Flatpak {
            version: "1.16.6-1".into(),
            conditional_x11: false,
            native_arch: Some("x86_64".into()),
            installations: installations(&fs, Some(HOME)).unwrap(),
        };
        let start = flatpak
            .parse_start(&words("--no-startup-id env A=1 flatpak --arch aarch64 run --branch=beta --verbose org.example.App --arg"))
            .unwrap();
        assert_eq!(start.id, "org.example.App");
        assert_eq!(start.arch.as_deref(), Some("aarch64"));
        assert_eq!(start.branch.as_deref(), Some("beta"));
        assert_eq!(start.selection, Selection::All);
        let start = flatpak
            .parse_start(&words(
                "/usr/bin/flatpak --installation extra run org.example.App//stable",
            ))
            .unwrap();
        assert_eq!(start.selection, Selection::Named("extra".into()));
        assert_eq!(start.branch.as_deref(), Some("stable"));
        assert_eq!(
            flatpak
                .parse_start(&words("flatpak run --user org.example.App"))
                .unwrap()
                .selection,
            Selection::User
        );
        assert_eq!(
            flatpak
                .parse_start(&words("flatpak --system run org.example.App"))
                .unwrap()
                .selection,
            Selection::System
        );
        assert!(flatpak.parse_start(&words("flatpak run --user")).is_none());
        assert!(
            flatpak
                .parse_start(&words("flatpak info org.example.App"))
                .is_none()
        );
        assert!(
            flatpak
                .parse_start(&words("GDK_BACKEND=x11 flatpak run a.b"))
                .is_none()
        );
        let start = flatpak
            .parse_start(&words("/var/lib/flatpak/exports/bin/org.example.App --x"))
            .unwrap();
        assert_eq!(
            (start.id.as_str(), start.export),
            ("org.example.App", Some(1))
        );
        assert!(
            flatpak
                .parse_start(&words("/opt/x/exports/bin/org.example.App"))
                .is_none()
        );
        let wrapper = "#!/bin/sh\nexec /usr/bin/flatpak run --branch=stable --arch=x86_64 org.example.App \"@\"\n";
        let fixed = wrapper_start(wrapper).unwrap();
        assert_eq!(
            (fixed.branch.as_deref(), fixed.arch.as_deref()),
            (Some("stable"), Some("x86_64"))
        );
    }

    #[test]
    fn resolution_takes_unset_values_from_the_first_current_link() {
        let tree = tree("1.16.6-1");
        app(&tree, USER, "org.example.App", "x86_64", "stable", "x11;");
        current(&tree, USER, "org.example.App", "x86_64", "stable");
        app(
            &tree,
            SYSTEM_DIR,
            "org.example.App",
            "x86_64",
            "beta",
            "x11;",
        );
        current(&tree, SYSTEM_DIR, "org.example.App", "x86_64", "beta");
        let (fs, flatpak) = model(&tree);
        let resolve = |command: &str| {
            let start = flatpak.parse_start(&words(command)).unwrap();
            flatpak.resolve(&fs, &start).unwrap()
        };
        let system = resolve("flatpak run --system org.example.App");
        assert_eq!(system.reference(), "app/org.example.App/x86_64/stable");
        assert_eq!(system.outcome, Outcome::OtherBranch);
        assert_eq!(
            resolve("flatpak run org.example.App").outcome,
            Outcome::Deployed(0)
        );
        assert_eq!(
            resolve("flatpak run --system org.example.App//beta").outcome,
            Outcome::Deployed(1)
        );
        assert_eq!(
            resolve("flatpak run --arch=aarch64 org.example.App").outcome,
            Outcome::OtherArch
        );
        let missing = resolve("flatpak run org.example.Missing");
        assert_eq!(missing.outcome, Outcome::Missing);
        assert_eq!(missing.reference(), "app/org.example.Missing/x86_64/master");
        let user_only = resolve("flatpak run --user org.example.Other");
        assert_eq!(user_only.outcome, Outcome::Missing);
        app(
            &tree,
            SYSTEM_DIR,
            "org.example.Other",
            "x86_64",
            "stable",
            "x11;",
        );
        assert_eq!(
            resolve("flatpak run --user org.example.Other").outcome,
            Outcome::OtherInstallation(1)
        );
        let export = resolve("/var/lib/flatpak/exports/bin/org.example.Gone");
        assert!(export.missing_file);
        assert_eq!(export.outcome, Outcome::Missing);
        let export = resolve("/var/lib/flatpak/exports/bin/org.example.Other");
        assert!(!export.missing_file);
        app(&tree, USER, "org.example.Third", "x86_64", "stable", "x11;");
        let export = resolve("/var/lib/flatpak/exports/bin/org.example.Third");
        assert!(export.missing_file);
        assert_eq!(export.outcome, Outcome::OtherInstallation(0));
    }

    fn layer(path: &str, sockets: &str) -> Layer {
        Layer {
            path: path.into(),
            sockets: Some(Line {
                value: sockets.into(),
                line: 2,
            }),
            ..Layer::default()
        }
    }

    #[test]
    fn clearing_x11_keeps_fallback_only_before_1_18() {
        let layers = [
            layer("/app", "fallback-x11;x11;"),
            layer("/o", "!x11;wayland;"),
        ];
        let old = merge(&layers, false).display_sockets();
        assert_eq!(
            old,
            Sockets {
                x11: false,
                fallback: true,
                wayland: true
            }
        );
        let new = merge(&layers, true).display_sockets();
        assert_eq!(
            new,
            Sockets {
                x11: false,
                fallback: false,
                wayland: true
            }
        );
        let cleared = merge(
            &[
                layer("/app", "x11;fallback-x11;"),
                layer("/o", "!fallback-x11;"),
            ],
            true,
        );
        assert!(cleared.display_sockets().x11);
        assert!(!cleared.display_sockets().fallback);
        assert_eq!(cleared.display_changes, [0, 1]);
        let untouched = merge(&[layer("/app", "x11;"), layer("/o", "pulseaudio;")], false);
        assert_eq!(untouched.display_changes, [0]);
    }

    #[test]
    fn the_display_depends_on_the_session_and_the_version() {
        let fallback = Sockets {
            fallback: true,
            ..Sockets::default()
        };
        let both = Sockets {
            fallback: true,
            wayland: true,
            ..Sockets::default()
        };
        let x11 = Sockets {
            x11: true,
            ..Sockets::default()
        };
        let wayland = Sockets {
            wayland: true,
            ..Sockets::default()
        };
        // i3 always has an X display and never a Wayland socket.
        for conditional in [false, true] {
            assert!(fallback.display(false, true, conditional));
            assert!(x11.display(false, true, conditional));
            assert!(!wayland.display(false, true, conditional));
            assert!(both.display(true, false, conditional));
            assert!(!x11.display(true, false, conditional));
        }
        assert!(fallback.display(true, true, false));
        assert!(!fallback.display(true, true, true));
        assert!(!fallback.display(true, false, false));
    }

    #[test]
    fn filesystems_bus_and_environment_follow_the_layer_rules() {
        let mut first = layer("/app", "x11;");
        first.filesystems = Some(Line {
            value: "home;~/.themes:ro;".into(),
            line: 3,
        });
        first.bus = vec![(
            "org.freedesktop.secrets".into(),
            Line {
                value: "talk".into(),
                line: 4,
            },
        )];
        let mut second = Layer {
            path: "/o".into(),
            ..Layer::default()
        };
        second.filesystems = Some(Line {
            value: "!home;".into(),
            line: 2,
        });
        second.bus = vec![(
            "org.freedesktop.secrets".into(),
            Line {
                value: "none".into(),
                line: 2,
            },
        )];
        second.environment = vec![(
            "GTK_THEME".into(),
            Line {
                value: "Nordic:dark".into(),
                line: 5,
            },
        )];
        let merged = merge(&[first, second], false);
        assert!(!merged.filesystem("home"));
        assert!(merged.filesystem("~/.themes"));
        assert!(!merged.bus_grant("org.freedesktop.secrets"));
        assert_eq!(merged.environment["GTK_THEME"].line, 5);
        assert_eq!(filesystem_name("host:rw"), "host");
        assert_eq!(filesystem_name("~/.icons/"), "~/.icons");
    }

    #[test]
    fn layers_put_system_overrides_on_system_apps_only() {
        let tree = tree("1.16.6-1");
        tree.file(
            "/etc/flatpak/installations.d/extra.conf",
            "[Installation \"extra\"]\nPath=/srv/flatpak\nPriority=5\n",
        );
        app(
            &tree,
            "/srv/flatpak",
            "org.example.Extra",
            "x86_64",
            "stable",
            "x11;",
        );
        current(
            &tree,
            "/srv/flatpak",
            "org.example.Extra",
            "x86_64",
            "stable",
        );
        app(&tree, USER, "org.example.Mine", "x86_64", "stable", "x11;");
        current(&tree, USER, "org.example.Mine", "x86_64", "stable");
        tree.file(
            "/var/lib/flatpak/overrides/global",
            "[Context]\nsockets=!x11;\n",
        )
        .file("/srv/flatpak/overrides/global", "[Context]\nsockets=x11;\n");
        let (fs, flatpak) = model(&tree);
        let installed = flatpak.installed(&fs).unwrap();
        assert_eq!(installed.len(), 2);
        let extra = installed
            .iter()
            .find(|d| d.id == "org.example.Extra")
            .unwrap();
        let layers = flatpak.layers(&fs, extra).unwrap();
        assert_eq!(layers.layers.len(), 2);
        assert_eq!(layers.layers[1].path, "/var/lib/flatpak/overrides/global");
        assert!(!merge(&layers.layers, false).display_sockets().x11);
        let mine = installed
            .iter()
            .find(|d| d.id == "org.example.Mine")
            .unwrap();
        assert_eq!(flatpak.layers(&fs, mine).unwrap().layers.len(), 1);
    }

    #[test]
    fn extension_points_take_their_versions_in_order() {
        let metadata = Metadata {
            path: "/m".into(),
            bytes: b"[Runtime]\nname=r\n\n[Extension org.gtk.Gtk3theme]\nversions=3.20;3.22\nversion=1\n\n[Extension org.freedesktop.Platform.Icontheme]\ndirectory=x\n".to_vec(),
        };
        let gtk = metadata.extension_points(".Gtk3theme", "48");
        assert_eq!(gtk[0].versions, ["3.20", "3.22"]);
        assert_eq!(gtk[0].line, 4);
        let icons = metadata.extension_points(".Icontheme", "48");
        assert_eq!(icons[0].versions, ["48"]);
    }
}
