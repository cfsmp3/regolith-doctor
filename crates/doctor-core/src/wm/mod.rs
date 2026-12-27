//! The window manager configuration of each Regolith session, worked out
//! from the files alone.
//!
//! - The root configuration: `~/.config/regolith3/i3/config` when that path
//!   exists, `~/.config/regolith3/sway/config` when it is a regular file,
//!   otherwise `/etc/regolith/<wm>/config`.
//! - Includes expand as the window managers expand them: variables, then a
//!   leading `~` or `$HOME`; a relative path starts from the directory of
//!   the file holding the include line; glob matches load in byte order
//!   (a name starting with `.` never matches); every match is taken by its
//!   real path, and a real path already read, a directory, a missing path
//!   and an include inside a `bar` or `mode` block load nothing.
//! - A root configuration including `$(/usr/bin/regolith-wm-partials <wm>)`
//!   uses the replacement model: that line stands for the partials the
//!   helper puts in force ([`partials`]), and an include of the helper's
//!   rendered file under `$XDG_RUNTIME_DIR` loads nothing. Otherwise the
//!   model is additive.
//! - Variables follow each window manager's rules ([`vars`]); in the
//!   replacement model i3 reads the partials in force as the one file the
//!   helper renders, so their variables reach every one of them.
//!   `set_from_resource` takes the session's resource value from the
//!   resolver of [`xres::session`](crate::xres::session), or the line's
//!   default when the session falls back to it.
//! - Bindings are parsed per window manager ([`bind`]); each remembers the
//!   variables its command uses. [`commands`] reads a binding's command
//!   the way each window manager reads it when the key is pressed.
//!   `same_as` points at
//!   the earlier binding of the same key: for i3, the first one outside
//!   modes (the one that keeps the key); for sway, the latest one in the
//!   same mode (the one replaced).
//! - Each file read is attributed to the installed package whose file list
//!   names it, diversions applied and the dpkg path filters honoured.
//! - [`validate`] asks the window managers' own checkers about a session
//!   and maps what they print back to files and lines of this model.

pub mod bind;
pub mod commands;
pub mod lines;
pub mod partials;
pub mod terminal_alt;
pub mod validate;
pub mod vars;
pub mod xwayland;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::dpkg;
use crate::finding::Session;
use crate::installed::InstalledSet;
use crate::rootfs::{FileKind, RootFs};
use crate::xres::catalogue;
use crate::xres::session::{self as xsession, HomeFiles, Resolved};
use bind::{BindKind, Identity, i3_string};
use lines::{Line, first_word, split_args, strip_quotes};
use partials::{Folder, Passed};
use vars::{Expansion, Substitution, Table};

/// The partial helper the newer root configurations include.
pub const HELPER: &str = "/usr/bin/regolith-wm-partials";

/// Where shipped partials live.
pub const SHIPPED_ROOT: &str = "/usr/share/regolith";

/// The package whose installation makes the i3 session count.
pub const I3_SESSION_PACKAGE: &str = "regolith-session-flashback";

/// The package whose installation makes the sway session count.
pub const SWAY_SESSION_PACKAGE: &str = "regolith-session-sway";

/// A window manager.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Wm {
    /// i3, the X11 session's.
    I3,
    /// sway, the Wayland session's.
    Sway,
}

impl Wm {
    /// The window manager of a session (i3 for anything but sway).
    pub fn of(session: Session) -> Wm {
        match session {
            Session::Sway => Wm::Sway,
            _ => Wm::I3,
        }
    }

    /// Its name, which is also its folder name.
    pub fn name(self) -> &'static str {
        match self {
            Wm::I3 => "i3",
            Wm::Sway => "sway",
        }
    }
}

/// A file and line.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
pub struct Origin {
    /// The file, as a path inside the root.
    pub path: String,
    /// The first physical line.
    pub line: u32,
}

/// How a session's partials are picked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Model {
    /// Every file the include lines reach loads.
    Additive,
    /// The partial helper picks the partials.
    Replacement,
}

/// Where a file read belongs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    /// The root configuration.
    Root,
    /// A file under `/usr/share/regolith`.
    Shipped,
    /// A file in the home.
    User,
    /// Anything else.
    Other,
}

/// The root configuration of a session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RootConfig {
    /// Its path as named.
    pub path: String,
    /// Whether it lives in the home.
    pub user: bool,
}

/// A file the window manager reads.
#[derive(Debug, Clone, Serialize)]
pub struct File {
    /// Its path: as named for the root configuration, folder and name for
    /// a partial the helper picks, otherwise its real path.
    pub path: String,
    /// Where it belongs.
    pub kind: Role,
    /// The installed package whose file list names it.
    pub package: Option<String>,
    /// The include line that brought it in.
    pub included_from: Option<Origin>,
    /// The shipped files it displaces (replacement model only).
    pub replaces: Vec<String>,
    /// The path the include matched or the helper picked, before links
    /// are resolved.
    #[serde(skip)]
    pub entry: String,
    /// The partial folder it sits in, when it sits in one.
    #[serde(skip)]
    pub folder: Option<Folder>,
    /// Its bytes.
    #[serde(skip)]
    pub bytes: Vec<u8>,
    /// Its logical lines.
    #[serde(skip)]
    pub lines: Vec<Line>,
}

impl File {
    /// The file name of the entry.
    pub fn name(&self) -> &str {
        self.entry.rsplit('/').next().unwrap_or_default()
    }
}

/// Why something an include touched did not load.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum SkipReason {
    /// Its real path was read earlier.
    AlreadyRead,
    /// It is a directory.
    Directory,
    /// A user partial of its name replaces it.
    Replaced,
    /// A user switch-off of its name turns it off.
    SwitchedOff,
    /// The helper ignores its name.
    IgnoredName,
    /// The helper passes the user entry over.
    PassedOver,
}

/// Something an include touched that did not load.
#[derive(Debug, Clone, Serialize)]
pub struct Skipped {
    /// Its path.
    pub path: String,
    /// Why it did not load.
    pub reason: SkipReason,
    /// The include line.
    pub included_from: Origin,
    /// The partial folder it sits in, when the helper listed it.
    #[serde(skip)]
    pub folder: Option<Folder>,
}

/// A file an include reached that could not be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unreadable {
    /// Its real path.
    pub path: String,
    /// The include line.
    pub included_from: Origin,
}

/// How a variable is defined.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum VarKind {
    /// `set`.
    Set,
    /// `set_from_resource`.
    SetFromResource,
}

/// The resource a `set_from_resource` line reads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ResourceUse {
    /// The key.
    pub key: String,
    /// Whether the session falls back to the line's default.
    pub uses_default: bool,
    /// Where the resolver found the value, when it is not the default.
    #[serde(skip)]
    pub source: Option<Origin>,
}

/// One variable definition.
#[derive(Debug, Clone, Serialize)]
pub struct Variable {
    /// The name as written, without `$`.
    pub name: String,
    /// The value the window manager stores.
    pub value: String,
    /// Where it is defined.
    pub origin: Origin,
    /// How.
    pub kind: VarKind,
    /// The resource read, for `set_from_resource`.
    pub resource: Option<ResourceUse>,
    /// The default as written, for `set_from_resource`.
    #[serde(skip)]
    pub default: Option<String>,
    /// The file, as an index into [`Config::files`].
    #[serde(skip)]
    pub file: usize,
}

/// One binding.
#[derive(Debug, Clone, Serialize)]
pub struct Binding {
    /// The mode, `default` outside modes.
    pub mode: String,
    /// The kind of line.
    #[serde(rename = "type")]
    pub kind: BindKind,
    /// The flags, sorted.
    pub flags: Vec<String>,
    /// The modifiers under canonical names, sorted.
    pub modifiers: Vec<String>,
    /// The key.
    pub key: String,
    /// The command, variables expanded.
    pub command: String,
    /// Where it is.
    pub origin: Origin,
    /// The earlier binding of the same key, by the session's rule.
    pub same_as: Option<Origin>,
    /// The file, as an index into [`Config::files`].
    #[serde(skip)]
    pub file: usize,
    /// The line, as an index into the file's lines.
    #[serde(skip)]
    pub line: usize,
    /// What decides equality.
    #[serde(skip)]
    pub identity: Identity,
    /// The variables the command uses, as indexes into
    /// [`Config::variables`] (the definition in force), in the order they
    /// first appear in the command as written.
    #[serde(skip)]
    pub uses: Vec<usize>,
}

impl Binding {
    /// Whether the binding carries a flag.
    pub fn has_flag(&self, flag: &str) -> bool {
        self.flags.iter().any(|f| f == flag)
    }

    /// Whether `other` hits the same key by `wm`'s rule: i3 compares only
    /// bindings outside modes, sway bindings of the same mode. Under sway
    /// `--to-code` tells bindings apart: a binding carrying it hits only
    /// another binding carrying it, so the later of two `--to-code`
    /// bindings of one key overwrites the earlier.
    pub fn same_key(&self, other: &Binding, wm: Wm) -> bool {
        let modes = match wm {
            Wm::I3 => self.mode == "default" && other.mode == "default",
            Wm::Sway => {
                self.mode == other.mode && self.has_flag("--to-code") == other.has_flag("--to-code")
            }
        };
        modes && self.identity == other.identity
    }
}

/// One bar block.
#[derive(Debug, Clone, Serialize)]
pub struct Bar {
    /// The line opening it.
    pub origin: Origin,
    /// Its id: the one it sets, or `bar-N` for the N-th bar block (counted
    /// from 0 among all bar blocks). Under sway an id another bar already
    /// has is refused and the bar keeps `bar-N`; under i3 both share it.
    pub id: String,
    /// Its status command.
    pub status_command: Option<String>,
    /// The file, as an index into [`Config::files`].
    #[serde(skip)]
    pub file: usize,
}

/// The kind of an exec line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecKind {
    /// `exec`.
    Exec,
    /// `exec_always`.
    ExecAlways,
}

/// One `exec` or `exec_always` line.
#[derive(Debug, Clone, Serialize)]
pub struct Exec {
    /// The kind.
    pub kind: ExecKind,
    /// The command, variables expanded.
    pub command: String,
    /// The program it starts.
    pub program: String,
    /// Where it is.
    pub origin: Origin,
    /// The file, as an index into [`Config::files`].
    #[serde(skip)]
    pub file: usize,
    /// The line, as an index into the file's lines.
    #[serde(skip)]
    pub line: usize,
}

/// A line that is neither blank nor a comment nor a lone brace, as the window
/// manager reads it.
#[derive(Debug, Clone)]
pub struct Statement {
    /// The file, as an index into [`Config::files`].
    pub file: usize,
    /// The line, as an index into the file's lines.
    pub line: usize,
    /// The first word in lower case.
    pub keyword: String,
    /// The text after variable replacement.
    pub text: String,
    /// Which variable definitions supplied bytes of the expanded text.
    pub substitutions: Vec<Substitution>,
    /// Whether it sits inside a block.
    pub in_block: bool,
    /// Whether it opens a block.
    pub opens: bool,
    /// The enclosing header's index in `Config::statements`.
    pub block_header: Option<usize>,
    /// The variables the window manager replaces in it, as indexes into
    /// [`Config::variables`] (the definition in force where it is read), in
    /// the order they first replace. The name a `set` or
    /// `set_from_resource` line defines is not a use of that line.
    pub uses: Vec<usize>,
}

/// A sway startup command: a top-level `exec` or `exec_always` line, which
/// sway queues while it reads the configuration and runs once the whole
/// configuration is read, replacing its variables again with the values
/// they have then.
#[derive(Debug, Clone)]
pub struct Startup {
    /// The file, as an index into [`Config::files`].
    pub file: usize,
    /// The line, as an index into the file's lines.
    pub line: usize,
    /// The command as it runs: the variables replaced with their final
    /// values.
    pub command: String,
    /// The names (without `$`) replaced in it with their final values, each
    /// once, in order.
    pub names: Vec<String>,
    /// The definitions that supplied ranges of the final command.
    pub substitutions: Vec<Substitution>,
}

/// The configuration of one session.
#[derive(Debug, Clone, Serialize)]
pub struct Config {
    /// The session.
    #[serde(skip)]
    pub session: Session,
    /// Whether the session is installed.
    pub installed: bool,
    /// Its root configuration.
    pub root: Option<RootConfig>,
    /// How its partials are picked.
    pub model: Option<Model>,
    /// The files read, in reading order.
    pub files: Vec<File>,
    /// What includes touched without loading it.
    pub skipped: Vec<Skipped>,
    /// The regular files includes reached but could not read.
    #[serde(skip)]
    pub unreadable: Vec<Unreadable>,
    /// The variable definitions, as read.
    pub variables: Vec<Variable>,
    /// The bindings, as read.
    pub bindings: Vec<Binding>,
    /// The bar blocks, as read.
    pub bars: Vec<Bar>,
    /// The exec lines, as read.
    pub execs: Vec<Exec>,
    /// Every statement read.
    #[serde(skip)]
    pub statements: Vec<Statement>,
    /// The user switch-offs in force (replacement model only), each with
    /// the shipped partials it turns off.
    #[serde(skip)]
    pub switch_offs: Vec<partials::InForce>,
    /// sway's startup commands, as they run once the configuration is read
    /// (empty for i3, which runs an `exec` line as it reads it).
    #[serde(skip)]
    pub startup: Vec<Startup>,
    /// The resolved resource database used to expand this configuration.
    #[serde(skip)]
    pub resources: Option<xsession::Resolved>,
    /// The variables after the last line, as seen by sway IPC commands.
    #[serde(skip)]
    pub variables_in_force: Table,
}

impl Config {
    fn empty(session: Session, installed: bool) -> Self {
        Config {
            session,
            installed,
            root: None,
            model: None,
            files: Vec::new(),
            skipped: Vec::new(),
            unreadable: Vec::new(),
            variables: Vec::new(),
            bindings: Vec::new(),
            bars: Vec::new(),
            execs: Vec::new(),
            statements: Vec::new(),
            switch_offs: Vec::new(),
            startup: Vec::new(),
            resources: None,
            variables_in_force: Table::default(),
        }
    }

    /// The origin of a line of a file.
    pub fn origin(&self, file: usize, line: usize) -> Origin {
        Origin {
            path: self.files[file].path.clone(),
            line: self.files[file].lines[line].first,
        }
    }

    /// The text of a statement's file line, before variables are replaced.
    pub fn raw(&self, file: usize, line: usize) -> &str {
        &self.files[file].lines[line].text
    }
}

/// Programs that only start or configure other programs: for these the
/// base name says nothing about what runs, so two exec lines starting one
/// of them start the same program only when the rest of the command is the
/// same too. `[` and `test` start a shell condition (`[ -z "$X" ] && a ||
/// b`): the program is what follows it.
pub const GENERIC_LAUNCHERS: [&str; 11] = [
    "systemctl",
    "dbus-update-activation-environment",
    "sh",
    "bash",
    "env",
    "exec",
    "nohup",
    "setsid",
    "systemd-run",
    "[",
    "test",
];

/// The words of an exec command from its program on: a leading
/// `--no-startup-id`, then a leading `env` with its `NAME=value` words,
/// then a leading `systemd-run --user --scope` dropped, quotes removed.
pub fn program_words(command: &str) -> Vec<String> {
    let words: Vec<String> = split_args(command)
        .iter()
        .map(|w| strip_quotes(w).to_owned())
        .collect();
    without_exec_prefixes(&words).to_vec()
}

/// Removes the launch prefixes from words that have already been split.
pub fn without_exec_prefixes(words: &[String]) -> &[String] {
    let mut rest = words;
    if rest.first().is_some_and(|w| w == "--no-startup-id") {
        rest = &rest[1..];
    }
    if rest.first().is_some_and(|w| base_name(w) == "env") {
        rest = &rest[1..];
        while rest.first().is_some_and(|w| w.contains('=')) {
            rest = &rest[1..];
        }
    }
    if rest.len() >= 3
        && base_name(&rest[0]) == "systemd-run"
        && rest[1] == "--user"
        && rest[2] == "--scope"
    {
        rest = &rest[3..];
    }
    rest
}

/// The last `/`-separated part of a word: a program's base name.
pub fn base_name(word: &str) -> &str {
    word.rsplit('/').next().unwrap_or_default()
}

/// The program an exec command starts: the base name of the first word
/// left once [`program_words`] has dropped the prefixes.
pub fn program(command: &str) -> String {
    program_words(command)
        .first()
        .map(|w| base_name(w).to_owned())
        .unwrap_or_default()
}

impl Exec {
    /// Whether two exec lines start the same program: equal programs, and
    /// for a generic launcher also equal words after the program word.
    pub fn same_program(&self, other: &Exec) -> bool {
        if self.program.is_empty() || self.program != other.program {
            return false;
        }
        !GENERIC_LAUNCHERS.contains(&self.program.as_str())
            || program_words(&self.command).get(1..) == program_words(&other.command).get(1..)
    }
}

/// What the configuration of every session depends on: the installed
/// sessions, the package owning each file and the home.
#[derive(Debug, Clone)]
pub struct World {
    /// The sessions the package database says are installed.
    pub installed: Vec<Session>,
    /// The installed packages by name.
    pub packages: Vec<String>,
    owners: HashMap<String, String>,
    home: Option<HomeFiles>,
    home_real: Option<String>,
}

impl World {
    /// Reads the installed set and the file lists. `home` is the home
    /// directory as a path inside the root, when the run has one.
    pub fn read(fs: &RootFs, home: Option<&str>) -> World {
        let status = crate::installed::read_database(fs)
            .ok()
            .flatten()
            .unwrap_or_default();
        Self::from_packages(fs, home, &status)
    }

    /// Builds the configuration model using an already read package database.
    pub fn from_packages(fs: &RootFs, home: Option<&str>, status: &[dpkg::Package]) -> World {
        let installed_named =
            |name: &str| status.iter().any(|p| p.name == name && p.is_installed());
        let mut installed = Vec::new();
        if installed_named(I3_SESSION_PACKAGE) {
            installed.push(Session::I3);
        }
        if installed_named(SWAY_SESSION_PACKAGE) {
            installed.push(Session::Sway);
        }
        let set = InstalledSet::new(status);
        let filters = dpkg::filter::read_path_filters(fs).unwrap_or_default();
        let mut owners = HashMap::new();
        if let Ok(files) = set.files(fs, |_| true) {
            for (index, package) in set.packages().iter().enumerate() {
                for path in files.of(index) {
                    if filters.excludes(path) {
                        continue;
                    }
                    let path = files.diversions().locate(path, package.name());
                    owners
                        .entry(path.to_owned())
                        .or_insert_with(|| package.name().to_owned());
                }
            }
        }
        let packages = set.packages().iter().map(|p| p.name().to_owned()).collect();
        let home = home.map(HomeFiles::new);
        let home_real = home.as_ref().and_then(|h| {
            fs.canonical(&h.home)
                .ok()
                .flatten()
                .map(|p| p.to_string_lossy().into_owned())
        });
        World {
            installed,
            packages,
            owners,
            home,
            home_real,
        }
    }

    /// The same installation without a home: what the stock root
    /// configuration loads with every shipped partial in force.
    pub fn without_home(&self) -> World {
        World {
            home: None,
            home_real: None,
            ..self.clone()
        }
    }

    /// Whether a session is installed.
    pub fn is_installed(&self, session: Session) -> bool {
        self.installed.contains(&session)
    }

    /// Whether a package is installed.
    pub fn has_package(&self, name: &str) -> bool {
        self.packages.iter().any(|p| p == name)
    }

    /// The home's files, when the run has a home.
    pub fn home(&self) -> Option<&HomeFiles> {
        self.home.as_ref()
    }

    /// The package whose file list names a path.
    pub fn owner(&self, path: &str) -> Option<&str> {
        self.owners.get(path).map(String::as_str)
    }

    /// Whether a path lies in the home.
    pub fn in_home(&self, path: &str) -> bool {
        let under =
            |base: &str| base == "/" || path == base || path.starts_with(&format!("{base}/"));
        self.home.as_ref().is_some_and(|h| under(&h.home))
            || self.home_real.as_deref().is_some_and(under)
    }

    /// A path in the user's Regolith folder, `~/.config/regolith3/<rel>`.
    pub fn user_path(&self, rel: &str) -> Option<String> {
        self.home.as_ref().map(|h| {
            let base = h.home.trim_end_matches('/');
            format!("{base}/.config/regolith3/{rel}")
        })
    }

    /// The four partial folders of a session, the user ones absent without
    /// a home.
    pub fn folders(&self, wm: Wm) -> [(Folder, Option<String>); 4] {
        [
            (
                Folder::ShippedCommon,
                Some(format!("{SHIPPED_ROOT}/common/config.d")),
            ),
            (
                Folder::ShippedSession,
                Some(format!("{SHIPPED_ROOT}/{}/config.d", wm.name())),
            ),
            (Folder::UserCommon, self.user_path("common-wm/config.d")),
            (
                Folder::UserSession,
                self.user_path(&format!("{}/config.d", wm.name())),
            ),
        ]
    }

    /// The configuration of a session, from its root configuration.
    pub fn config(&self, fs: &RootFs, session: Session) -> Config {
        let root = catalogue::root_config(fs, self.home.as_ref(), session);
        self.config_from(fs, session, &root)
    }

    /// The configuration of a session as its window manager's own checker
    /// sees it: every `set_from_resource` variable at its default, since
    /// neither `i3 -C` nor `sway -C` consults the user's resources.
    pub fn config_at_defaults(&self, fs: &RootFs, session: Session) -> Config {
        let root = catalogue::root_config(fs, self.home.as_ref(), session);
        self.build(fs, session, &root, true, &[], &[])
    }

    /// The configuration of a session as it would be with each resource
    /// of `resources` (key, value) set in the user's resources: what a fix
    /// that writes those resources leaves.
    pub fn config_with_resources(
        &self,
        fs: &RootFs,
        session: Session,
        resources: &[(String, String)],
    ) -> Config {
        let root = catalogue::root_config(fs, self.home.as_ref(), session);
        self.build(fs, session, &root, false, resources, &[])
    }

    /// Builds a configuration with selected resources left at their defaults.
    pub fn config_ignoring_resources(
        &self,
        fs: &RootFs,
        session: Session,
        keys: &[&str],
    ) -> Config {
        let root = catalogue::root_config(fs, self.home.as_ref(), session);
        self.build(fs, session, &root, false, &[], keys)
    }

    /// The configuration a session would have with `root` as its root
    /// configuration.
    pub fn config_from(&self, fs: &RootFs, session: Session, root: &str) -> Config {
        self.build(fs, session, root, false, &[], &[])
    }

    /// The configuration from `root`; with `defaults`, every
    /// `set_from_resource` variable takes its default; a resource of
    /// `overrides` takes the value given there.
    fn build(
        &self,
        fs: &RootFs,
        session: Session,
        root: &str,
        defaults: bool,
        overrides: &[(String, String)],
        ignored_resources: &[&str],
    ) -> Config {
        let mut config = Config::empty(session, self.is_installed(session));
        let bytes = match fs.kind(root) {
            Ok(FileKind::File) => fs.read(root).ok().flatten(),
            _ => None,
        };
        let Some(bytes) = bytes else {
            return config;
        };
        let wm = Wm::of(session);
        let layers = crate::session::settings::Layers::for_home(fs, self.home.as_ref(), session);
        config.root = Some(RootConfig {
            path: root.to_owned(),
            user: match layers.layer_of(root) {
                Some(layer) => layer == crate::session::settings::Layer::User,
                None => self.in_home(root),
            },
        });
        let helper = format!("$({HELPER} {})", wm.name());
        let replacement = lines::logical(&bytes, wm).iter().any(|line| {
            let (keyword, rest) = first_word(&line.text);
            !line.comment
                && keyword.eq_ignore_ascii_case("include")
                && strip_quotes(rest.trim()) == helper
        });
        config.model = Some(if replacement {
            Model::Replacement
        } else {
            Model::Additive
        });
        let mut walker = Walker {
            fs,
            world: self,
            wm,
            resolved: xsession::resolve_in(fs, self.home.as_ref(), session, &layers),
            defaults,
            overrides,
            ignored_resources,
            config,
            read: HashSet::new(),
            table: Table::default(),
            startup: Vec::new(),
        };
        let real = fs.canonical(root).ok().flatten();
        walker.read.extend(real.clone());
        walker.unit(vec![Member {
            path: root.to_owned(),
            entry: root.to_owned(),
            real,
            role: Role::Root,
            folder: None,
            included_from: None,
            replaces: Vec::new(),
            bytes,
        }]);
        walker.run_startup();
        let mut config = walker.config;
        config.resources = Some(walker.resolved);
        config.variables_in_force = walker.table;
        link_same_keys(&mut config, wm);
        config
    }
}

/// Fills in `same_as`.
fn link_same_keys(config: &mut Config, wm: Wm) {
    for at in 0..config.bindings.len() {
        let b = &config.bindings[at];
        let earlier = &config.bindings[..at];
        // i3 keeps the first binding, sway the latest.
        let same = match wm {
            Wm::I3 => earlier.iter().find(|a| a.same_key(b, wm)),
            Wm::Sway => earlier.iter().rev().find(|a| a.same_key(b, wm)),
        };
        let origin = same.map(|a| a.origin.clone());
        config.bindings[at].same_as = origin;
    }
}

/// A file about to be read.
struct Member {
    path: String,
    entry: String,
    real: Option<PathBuf>,
    role: Role,
    folder: Option<Folder>,
    included_from: Option<Origin>,
    replaces: Vec<String>,
    bytes: Vec<u8>,
}

/// An open block.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Block {
    Mode(String),
    Bar(usize),
    Other,
}

struct Walker<'a> {
    fs: &'a RootFs,
    world: &'a World,
    wm: Wm,
    resolved: Resolved,
    /// Every `set_from_resource` variable takes its default.
    defaults: bool,
    /// Resources given another value than the files give.
    overrides: &'a [(String, String)],
    ignored_resources: &'a [&'a str],
    config: Config,
    read: HashSet<PathBuf>,
    table: Table,
    /// sway's startup commands queued so far, as (file, line).
    startup: Vec<(usize, usize)>,
}

impl Walker<'_> {
    fn role(&self, path: &str) -> Role {
        if path.starts_with(&format!("{SHIPPED_ROOT}/")) {
            Role::Shipped
        } else if self.world.in_home(path) {
            Role::User
        } else {
            Role::Other
        }
    }

    fn push(&mut self, member: Member) -> usize {
        self.read.extend(member.real.clone());
        let package = match member.role {
            Role::Root => None,
            _ => self.world.owner(&member.path).map(str::to_owned),
        };
        let lines = lines::logical(&member.bytes, self.wm);
        self.config.files.push(File {
            path: member.path,
            kind: member.role,
            package,
            included_from: member.included_from,
            replaces: member.replaces,
            entry: member.entry,
            folder: member.folder,
            bytes: member.bytes,
            lines,
        });
        self.config.files.len() - 1
    }

    /// Reads files the window manager takes as one: a single file, or the
    /// partials the helper renders into one.
    fn unit(&mut self, members: Vec<Member>) {
        match self.wm {
            Wm::I3 => {
                let files: Vec<usize> = members.into_iter().map(|m| self.push(m)).collect();
                for &file in &files {
                    self.gather_i3(file);
                }
                // i3 replaces the variables of the whole file before it
                // reads any statement, so what the file includes later
                // does not reach its own lines.
                let expanded: Vec<Vec<(Expansion, Vec<usize>)>> = files
                    .iter()
                    .map(|&file| {
                        let lines = &self.config.files[file].lines;
                        (0..lines.len())
                            .map(|index| {
                                let line = &lines[index];
                                let text = line.text.trim();
                                let uses = if line.comment || line.is_blank() {
                                    Vec::new()
                                } else {
                                    self.line_uses(file, index, text)
                                };
                                (self.table.trace_i3(text), uses)
                            })
                            .collect()
                    })
                    .collect();
                for (file, texts) in files.into_iter().zip(expanded) {
                    self.statements(file, Some(texts));
                }
            }
            Wm::Sway => {
                for member in members {
                    let file = self.push(member);
                    self.statements(file, None);
                }
            }
        }
    }

    /// The value a `set_from_resource` line gives, whether it is the default,
    /// and the origin of a resolved resource value.
    fn resource(&self, key: &str, default: &str) -> (String, bool, Option<Origin>) {
        if self.ignored_resources.contains(&key) {
            return (default.to_owned(), true, None);
        }
        if let Some((_, value)) = self.overrides.iter().find(|(k, _)| k == key) {
            return (value.clone(), false, None);
        }
        let key_bytes = key.as_bytes();
        match self.resolved.lookup(key_bytes) {
            Some(entry) if !self.defaults && !self.resolved.uses_default(key_bytes) => (
                String::from_utf8_lossy(&entry.definition.value).into_owned(),
                false,
                Some(Origin {
                    path: entry.definition.path.clone(),
                    line: entry.definition.line,
                }),
            ),
            _ => (default.to_owned(), true, None),
        }
    }

    /// The variables a line uses where it is read, as indexes into the
    /// variables defined so far (the definition in force), in the order they
    /// first replace: the names the window manager's replacement finds in
    /// the line as written. A `set` or `set_from_resource` line uses the
    /// names in what follows the name it defines, never its own definition.
    fn line_uses(&self, file: usize, index: usize, text: &str) -> Vec<usize> {
        let (keyword, rest) = first_word(text);
        let scanned = if keyword.eq_ignore_ascii_case("set")
            || keyword.eq_ignore_ascii_case("set_from_resource")
        {
            match first_word(rest) {
                (name, value) if name.starts_with('$') => value,
                _ => text,
            }
        } else {
            text
        };
        let names = match self.wm {
            Wm::I3 => self.table.uses_i3(scanned),
            Wm::Sway => self.table.uses_sway(scanned),
        };
        let first = self.config.files[file].lines[index].first;
        names
            .iter()
            .filter_map(|name| {
                self.config.variables.iter().rposition(|v| {
                    name.strip_prefix('$') == Some(v.name.as_str())
                        && !(v.file == file && v.origin.line == first)
                })
            })
            .collect()
    }

    /// sway: the queued startup commands, their variables replaced with the
    /// values the whole configuration leaves.
    fn run_startup(&mut self) {
        for (file, line) in std::mem::take(&mut self.startup) {
            let raw = split_args(self.config.files[file].lines[line].text.trim()).join(" ");
            let command = self.table.trace_sway(&raw).join_args(1);
            let names = self
                .table
                .uses_sway(&raw)
                .into_iter()
                .map(|n| n.trim_start_matches('$').to_owned())
                .collect();
            self.config.startup.push(Startup {
                file,
                line,
                command: command.text,
                names,
                substitutions: command.substitutions,
            });
        }
    }

    fn define(
        &mut self,
        file: usize,
        line: usize,
        name: &str,
        value: Expansion,
        sfr: Option<(String, String, bool, Option<Origin>)>,
    ) {
        self.table.define(
            name,
            value.clone(),
            Some(self.config.variables.len()),
            self.wm == Wm::I3,
        );
        let (kind, resource, default) = match sfr {
            Some((key, default, uses_default, source)) => (
                VarKind::SetFromResource,
                Some(ResourceUse {
                    key,
                    uses_default,
                    source,
                }),
                Some(default),
            ),
            None => (VarKind::Set, None, None),
        };
        let origin = self.config.origin(file, line);
        self.config.variables.push(Variable {
            name: name.trim_start_matches('$').to_owned(),
            value: value.text,
            origin,
            kind,
            resource,
            default,
            file,
        });
    }

    /// i3: the `set` and `set_from_resource` lines of a file, all taken
    /// before any replacement.
    fn gather_i3(&mut self, file: usize) {
        for index in 0..self.config.files[file].lines.len() {
            let line = &self.config.files[file].lines[index];
            if line.comment || line.is_blank() {
                continue;
            }
            let text = line.text.clone();
            let (keyword, rest) = first_word(&text);
            if keyword.eq_ignore_ascii_case("set") && !rest.is_empty() {
                let (name, value) = first_word(rest);
                if name.starts_with('$') {
                    self.define(
                        file,
                        index,
                        name,
                        Expansion::literal(value.to_owned()),
                        None,
                    );
                }
            } else if keyword.eq_ignore_ascii_case("set_from_resource") {
                let (name, rest) = first_word(rest);
                let (key, default) = first_word(rest);
                if name.starts_with('$') {
                    let (value, uses_default, source) = self.resource(key, default);
                    let sfr = Some((key.to_owned(), default.to_owned(), uses_default, source));
                    self.define(file, index, name, Expansion::literal(value), sfr);
                }
            }
        }
    }

    /// sway: replaces the variables of a line, defining the ones a `set`
    /// or `set_from_resource` line sets.
    fn expand_sway(&mut self, file: usize, index: usize, text: &str, top: bool) -> Expansion {
        let args = split_args(text);
        let keyword = args
            .first()
            .map(|a| a.to_ascii_lowercase())
            .unwrap_or_default();
        if top && keyword == "set" && args.len() >= 3 && args[1].starts_with('$') {
            let value = self.table.trace_sway(&args[2..].join(" ")).join_args(0);
            let name = args[1].clone();
            let text = format!("{} {name} {}", args[0], value.text);
            self.define(file, index, &name, value, None);
            return Expansion::literal(text);
        }
        if top && keyword == "set_from_resource" && args.len() >= 3 && args[1].starts_with('$') {
            let expanded = self.table.trace_sway(&args[2..].join(" "));
            let rest = split_args(&expanded.text);
            let key = rest.first().cloned().unwrap_or_default();
            let default = expanded.join_args(1);
            let (value, uses_default, source) = self.resource(&key, &default.text);
            let name = args[1].clone();
            let fallback = default.text.clone();
            self.define(
                file,
                index,
                &name,
                if uses_default {
                    default
                } else {
                    Expansion::literal(value)
                },
                Some((key, fallback, uses_default, source)),
            );
            return Expansion::literal(format!("{} {name} {}", args[0], rest.join(" ")));
        }
        self.table.trace_sway(&args.join(" "))
    }

    /// Reads the statements of a file in order. `expanded` holds i3's
    /// replaced text of every line with the variables it uses; sway
    /// replaces line by line.
    fn statements(&mut self, file: usize, expanded: Option<Vec<(Expansion, Vec<usize>)>>) {
        let lines = self.config.files[file].lines.clone();
        let significant: Vec<usize> = (0..lines.len())
            .filter(|&i| !lines[i].comment && !lines[i].is_blank())
            .collect();
        let mut stack: Vec<(Block, usize)> = Vec::new();
        let mut skip_brace = false;
        for (pos, &index) in significant.iter().enumerate() {
            let raw = lines[index].text.trim();
            if skip_brace && raw == "{" {
                skip_brace = false;
                continue;
            }
            skip_brace = false;
            if raw == "}" {
                stack.pop();
                continue;
            }
            let brace_next = significant
                .get(pos + 1)
                .is_some_and(|&next| lines[next].text.trim() == "{");
            let opens = raw.ends_with('{') || brace_next;
            let top = stack.is_empty();
            let (
                Expansion {
                    text,
                    substitutions,
                },
                uses,
            ) = match &expanded {
                Some(texts) => texts[index].clone(),
                None => {
                    let uses = self.line_uses(file, index, raw);
                    (self.expand_sway(file, index, raw, top && !opens), uses)
                }
            };
            let (keyword, rest) = first_word(&text);
            let keyword = keyword.to_ascii_lowercase();
            if self.wm == Wm::Sway
                && top
                && !opens
                && matches!(keyword.as_str(), "exec" | "exec_always")
            {
                self.startup.push((file, index));
            }
            let statement = self.config.statements.len();
            self.config.statements.push(Statement {
                file,
                line: index,
                keyword: keyword.clone(),
                text: text.clone(),
                substitutions,
                in_block: !top,
                opens,
                block_header: stack.last().map(|&(_, header)| header),
                uses,
            });
            if opens {
                skip_brace = brace_next;
                let opener = text.trim_end_matches('{').trim_end().to_owned();
                stack.push((self.open_block(file, index, &opener, top), statement));
                continue;
            }
            match stack.last().map(|(block, _)| block.clone()) {
                None => self.directive(file, index, &keyword, rest, &text, "default"),
                Some(Block::Mode(mode)) if stack.len() == 1 => {
                    if keyword.starts_with("bind") {
                        self.binding(file, index, &keyword, rest, &text, &mode);
                    } else if keyword.starts_with("unbind") {
                        self.unbinding(file, index, &text, &mode);
                    }
                }
                Some(Block::Bar(bar)) => self.bar_line(bar, &keyword, rest, &text),
                _ => {}
            }
        }
    }

    fn open_block(&mut self, file: usize, index: usize, opener: &str, top: bool) -> Block {
        let (keyword, rest) = first_word(opener);
        if !top {
            return Block::Other;
        }
        if keyword.eq_ignore_ascii_case("bar") && rest.is_empty() {
            let bar = self.config.bars.len();
            let origin = self.config.origin(file, index);
            self.config.bars.push(Bar {
                origin,
                id: format!("bar-{bar}"),
                status_command: None,
                file,
            });
            return Block::Bar(bar);
        }
        if keyword.eq_ignore_ascii_case("mode") {
            let mut name = rest;
            if let Some(after) = name.strip_prefix("--pango_markup") {
                name = after.trim_start();
            }
            return Block::Mode(strip_quotes(name.trim()).to_owned());
        }
        Block::Other
    }

    fn bar_line(&mut self, bar: usize, keyword: &str, rest: &str, text: &str) {
        match (keyword, self.wm) {
            ("id", Wm::I3) => {
                let (id, _) = first_word(rest);
                self.config.bars[bar].id = strip_quotes(id).to_owned();
            }
            ("id", Wm::Sway) => {
                // sway refuses an id another bar already has ("Id unchanged"),
                // so the bar keeps the one it was assigned.
                if let Some(id) = split_args(text).get(1) {
                    let id = strip_quotes(id);
                    let taken = self
                        .config
                        .bars
                        .iter()
                        .enumerate()
                        .any(|(i, b)| i != bar && b.id == id);
                    if !taken {
                        self.config.bars[bar].id = id.to_owned();
                    }
                }
            }
            ("status_command", Wm::I3) => {
                self.config.bars[bar].status_command = Some(i3_string(rest));
            }
            ("status_command", Wm::Sway) => {
                let args = split_args(text);
                let words: Vec<&str> = args[1..].iter().map(|a| strip_quotes(a)).collect();
                self.config.bars[bar].status_command = Some(words.join(" "));
            }
            _ => {}
        }
    }

    fn directive(
        &mut self,
        file: usize,
        index: usize,
        keyword: &str,
        rest: &str,
        text: &str,
        mode: &str,
    ) {
        match keyword {
            "include" => {
                let arg = match self.wm {
                    Wm::I3 => i3_string(rest),
                    Wm::Sway => rest.trim().to_owned(),
                };
                self.include(file, index, strip_quotes(arg.trim()));
            }
            "exec" | "exec_always" => {
                let command = match self.wm {
                    Wm::I3 => rest.trim_end_matches([' ', '\t', '\r']).to_owned(),
                    Wm::Sway => split_args(text)[1..].join(" "),
                };
                let origin = self.config.origin(file, index);
                self.config.execs.push(Exec {
                    kind: if keyword == "exec" {
                        ExecKind::Exec
                    } else {
                        ExecKind::ExecAlways
                    },
                    program: program(&command),
                    command,
                    origin,
                    file,
                    line: index,
                });
            }
            k if k.starts_with("bind") => self.binding(file, index, keyword, rest, text, mode),
            "unbindsym" | "unbindcode" | "unbindswitch" => self.unbinding(file, index, text, mode),
            _ => {}
        }
    }

    /// sway's `unbindsym`, `unbindcode` and `unbindswitch`: the binding of
    /// that key in the mode goes away, so a later binding of the key binds
    /// it afresh instead of overwriting it. i3 has no such command (it
    /// reports a configuration error for the line).
    fn unbinding(&mut self, file: usize, index: usize, text: &str, mode: &str) {
        if self.wm != Wm::Sway {
            return;
        }
        let mut args = split_args(text);
        let Some(bind) = args
            .first()
            .and_then(|k| k.strip_prefix("un"))
            .map(str::to_owned)
        else {
            return;
        };
        args[0] = bind;
        // The parser wants a command; the key is all that counts here.
        args.push("nop".to_owned());
        let Some(parsed) = bind::parse_sway(&args) else {
            return;
        };
        let gone = Binding {
            mode: mode.to_owned(),
            kind: parsed.kind,
            flags: parsed.flags,
            modifiers: parsed.modifiers,
            key: parsed.key,
            command: parsed.command,
            origin: self.config.origin(file, index),
            same_as: None,
            file,
            line: index,
            identity: parsed.identity,
            uses: Vec::new(),
        };
        self.config
            .bindings
            .retain(|b| !b.same_key(&gone, Wm::Sway));
    }

    fn binding(
        &mut self,
        file: usize,
        index: usize,
        keyword: &str,
        rest: &str,
        text: &str,
        mode: &str,
    ) {
        let parsed = match self.wm {
            Wm::I3 => match keyword {
                "bindsym" => bind::parse_i3(BindKind::Bindsym, rest),
                "bindcode" => bind::parse_i3(BindKind::Bindcode, rest),
                // i3 reads any other word starting with `bind` as `bind`
                // followed by the rest of the word, which takes keycodes.
                _ => {
                    let raw = first_word(text).0;
                    let tail = format!("{} {rest}", &raw[4..]);
                    bind::parse_i3(BindKind::Bindcode, tail.trim_start())
                }
            },
            Wm::Sway => bind::parse_sway(&split_args(text)),
        };
        let Some(parsed) = parsed else { return };
        let origin = self.config.origin(file, index);
        let uses = self.uses(file, index, keyword);
        self.config.bindings.push(Binding {
            mode: mode.to_owned(),
            kind: parsed.kind,
            flags: parsed.flags,
            modifiers: parsed.modifiers,
            key: parsed.key,
            command: parsed.command,
            origin,
            same_as: None,
            file,
            line: index,
            identity: parsed.identity,
            uses,
        });
    }

    /// The variables the command of the binding on a line uses, as written
    /// on the line: the line is parsed before replacement and the names the
    /// command holds are matched against the variables in force.
    fn uses(&self, file: usize, index: usize, keyword: &str) -> Vec<usize> {
        let raw = self.config.files[file].lines[index].text.trim();
        let (word, rest) = first_word(raw);
        let parsed = match self.wm {
            Wm::I3 => match keyword {
                "bindsym" => bind::parse_i3(BindKind::Bindsym, rest),
                "bindcode" => bind::parse_i3(BindKind::Bindcode, rest),
                _ => word.get(4..).and_then(|tail| {
                    bind::parse_i3(BindKind::Bindcode, format!("{tail} {rest}").trim_start())
                }),
            },
            Wm::Sway => bind::parse_sway(&split_args(raw)),
        };
        let Some(parsed) = parsed else {
            return Vec::new();
        };
        let names = match self.wm {
            Wm::I3 => self.table.uses_i3(&parsed.command),
            Wm::Sway => self.table.uses_sway(&parsed.command),
        };
        names
            .iter()
            .filter_map(|name| {
                self.config
                    .variables
                    .iter()
                    .rposition(|v| name.strip_prefix('$') == Some(v.name.as_str()))
            })
            .collect()
    }

    fn folder_of(&self, entry: &str) -> Option<Folder> {
        let dir = Path::new(entry).parent()?.to_str()?;
        self.world
            .folders(self.wm)
            .iter()
            .find(|(_, path)| path.as_deref() == Some(dir))
            .map(|(folder, _)| *folder)
    }

    fn include(&mut self, file: usize, index: usize, arg: &str) {
        let origin = self.config.origin(file, index);
        if arg == format!("$({HELPER} {})", self.wm.name()) {
            self.helper(origin);
            return;
        }
        if ["$XDG_RUNTIME_DIR/", "${XDG_RUNTIME_DIR}/"]
            .iter()
            .any(|p| {
                arg.strip_prefix(p)
                    .is_some_and(|r| r.starts_with("regolith3/wm-partials/"))
            })
        {
            return;
        }
        let Some(pattern) = self.expand_home(arg) else {
            return;
        };
        let pattern = if pattern.starts_with('/') {
            pattern
        } else {
            let holder = &self.config.files[file];
            let real = self
                .fs
                .canonical(&holder.path)
                .ok()
                .flatten()
                .unwrap_or(PathBuf::from(&holder.path));
            let dir = real
                .parent()
                .unwrap_or(Path::new("/"))
                .to_string_lossy()
                .into_owned();
            format!("{}/{pattern}", dir.trim_end_matches('/'))
        };
        for entry in glob(self.fs, &pattern) {
            let Some(real) = self.fs.canonical(&entry).ok().flatten() else {
                continue;
            };
            let path = real.to_string_lossy().into_owned();
            let skip = |reason| Skipped {
                path: path.clone(),
                reason,
                included_from: origin.clone(),
                folder: None,
            };
            match self.fs.kind(&real) {
                Ok(FileKind::Dir) => self.config.skipped.push(skip(SkipReason::Directory)),
                Ok(FileKind::File) if self.read.contains(&real) => {
                    self.config.skipped.push(skip(SkipReason::AlreadyRead));
                }
                Ok(FileKind::File) => {
                    let Some(bytes) = self.fs.read(&real).ok().flatten() else {
                        self.config.unreadable.push(Unreadable {
                            path,
                            included_from: origin.clone(),
                        });
                        continue;
                    };
                    let member = Member {
                        role: self.role(&path),
                        folder: self.folder_of(&entry),
                        path,
                        entry,
                        real: Some(real),
                        included_from: Some(origin.clone()),
                        replaces: Vec::new(),
                        bytes,
                    };
                    self.unit(vec![member]);
                }
                _ => {}
            }
        }
    }

    /// A leading `~` or `$HOME` replaced by the home; `None` when the path
    /// needs a home and the run has none.
    fn expand_home(&self, arg: &str) -> Option<String> {
        for prefix in ["~", "$HOME", "${HOME}"] {
            if let Some(rest) = arg.strip_prefix(prefix) {
                if rest.is_empty() || rest.starts_with('/') {
                    let home = self.world.home()?;
                    return Some(format!("{}{rest}", home.home.trim_end_matches('/')));
                }
            }
        }
        Some(arg.to_owned())
    }

    fn helper(&mut self, origin: Origin) {
        let selection = partials::select(self.fs, &self.world.folders(self.wm));
        self.config.switch_offs.extend(selection.switch_offs);
        for (path, folder, why) in selection.passed {
            let reason = match why {
                Passed::Replaced => SkipReason::Replaced,
                Passed::SwitchedOff => SkipReason::SwitchedOff,
                Passed::IgnoredName => SkipReason::IgnoredName,
                Passed::PassedOver => SkipReason::PassedOver,
            };
            self.config.skipped.push(Skipped {
                path,
                reason,
                included_from: origin.clone(),
                folder: Some(folder),
            });
        }
        let mut members = Vec::new();
        // A partial that can no longer be read is left out.
        let fs = self.fs;
        let readable = selection.in_force.into_iter().filter_map(|partial| {
            let bytes = fs.read(&partial.path).ok().flatten()?;
            Some((partial, bytes))
        });
        for (partial, bytes) in readable {
            members.push(Member {
                real: self.fs.canonical(&partial.path).ok().flatten(),
                role: if partial.folder.is_shipped() {
                    Role::Shipped
                } else {
                    Role::User
                },
                folder: Some(partial.folder),
                entry: partial.path.clone(),
                path: partial.path,
                included_from: Some(origin.clone()),
                replaces: partial.replaces,
                bytes,
            });
        }
        self.unit(members);
    }
}

fn has_magic(component: &str) -> bool {
    component.contains(['*', '?', '['])
}

/// The paths a glob pattern matches inside the root, in byte order. A
/// pattern without wildcards gives itself; a name starting with `.` is
/// matched only by a pattern component starting with `.`.
pub fn glob(fs: &RootFs, pattern: &str) -> Vec<String> {
    let mut components: Vec<&str> = Vec::new();
    for component in pattern.split('/') {
        match component {
            "" | "." => {}
            ".." => {
                components.pop();
            }
            c => components.push(c),
        }
    }
    if !components.iter().any(|c| has_magic(c)) {
        return vec![format!("/{}", components.join("/"))];
    }
    let mut candidates = vec![String::new()];
    for component in components {
        let mut next = Vec::new();
        for base in &candidates {
            if has_magic(component) {
                let dir = if base.is_empty() {
                    "/".to_owned()
                } else {
                    base.clone()
                };
                for name in fs.read_dir(&dir).unwrap_or_default() {
                    if name.starts_with('.') && !component.starts_with('.') {
                        continue;
                    }
                    if dpkg::filter::fnmatch(component, &name) {
                        next.push(format!("{base}/{name}"));
                    }
                }
            } else {
                next.push(format!("{base}/{component}"));
            }
        }
        candidates = next;
    }
    candidates.sort();
    candidates
}

#[cfg(test)]
mod tests;
