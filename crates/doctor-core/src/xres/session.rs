//! The resolver: the resources each Regolith session ends up with.
//!
//! The i3 session (X11) merges, with xrdb and `cpp -P` (`COLOR` defined):
//!
//! 1. every file of `/etc/X11/Xresources` whose name matches
//!    `[A-Za-z0-9_-]+`, in name order, as the display manager does; on
//!    Fedora, where `/etc/X11/Xresources` is one file, that file, without
//!    the preprocessor, as its X login and the session script merge it;
//! 2. `~/.Xresources`, when it exists;
//! 3. the layer files, weakest first, with the layer include directories;
//! 4. the look's `root`, with the same `-I`, when it exists;
//! 5. the layer files again, then the last numeric home or layer DPI;
//! 6. then every entry whose line `name:<TAB>value` (valid UTF-8) matches
//!    the regular expression `wm.workspace.` gets each `"` of its value
//!    turned into `'`.
//!
//! The sway session (Wayland) merges, with trawld and `cpp`:
//!
//! 1. `~/.Xresources`, when it is a regular file;
//! 2. twice: the layer files, the look's `root`, the layer files, each when it
//!    is a regular file, with the same `-I`; the look is selected anew in
//!    each pass from what has been merged so far;
//! 3. then every key that contains `wm.workspace.` gets each `"` of its
//!    value turned into `'`.
//!
//! The look is the folder `regolith.look.path` names when that is an
//! directory with a readable root (a relative path from the home, where the session
//! scripts run), otherwise the default look: the newest folder of
//! `/usr/share/regolith-look` by birth time (by modification time when
//! some folder has no birth time), or `/usr/share/regolith-look/default`
//! when there is none. The i3 session finds the setting with the resource
//! manager's matching and reads it as `xrescat` prints it
//! ([`xrm::xlib_value`]); sway reads exactly that key's stored text.

use std::time::SystemTime;

use super::cpp::{self, Layout, Options, Output};
use super::db::{self, Database, Definition, Entry, Grammar, Parsed};
use super::xrm;
use crate::finding::Session;
use crate::rootfs::{FileKind, RootFs};
use crate::session::settings::{Layer, Layers, readable_file};

/// The directory of the shipped looks.
pub const LOOK_ROOT: &str = "/usr/share/regolith-look";
/// The look used when nothing else can be.
pub const BUILTIN_DEFAULT_LOOK: &str = "/usr/share/regolith-look/default";
/// The display manager's resource directory.
pub const SYSTEM_RESOURCES: &str = "/etc/X11/Xresources";
/// The key that selects the look.
pub const LOOK_KEY: &str = "regolith.look.path";

/// The resource files of a home directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HomeFiles {
    /// The home directory, as a path inside the root without a trailing
    /// slash.
    pub home: String,
}

impl HomeFiles {
    /// The files of `home`.
    pub fn new(home: &str) -> Self {
        let home = home.trim_end_matches('/');
        HomeFiles {
            home: if home.is_empty() {
                "/".into()
            } else {
                home.to_owned()
            },
        }
    }

    fn join(&self, rel: &str) -> String {
        if self.home == "/" {
            format!("/{rel}")
        } else {
            format!("{}/{rel}", self.home)
        }
    }

    /// `~/.Xresources`.
    pub fn xresources(&self) -> String {
        self.join(".Xresources")
    }

    /// `~/.config/regolith3/Xresources`, the Regolith user file.
    pub fn user_file(&self) -> String {
        self.join(".config/regolith3/Xresources")
    }

    /// `~/.config/regolith3/Xresources.d`, the `-I` directory.
    pub fn include_dir(&self) -> String {
        self.join(".config/regolith3/Xresources.d")
    }

    /// `~/.config/regolith3/looks`.
    pub fn looks(&self) -> String {
        self.join(".config/regolith3/looks")
    }

    /// Whether a path inside the root lies in the home directory.
    pub fn contains(&self, path: &str) -> bool {
        self.home == "/" || path == self.home || path.starts_with(&format!("{}/", self.home))
    }

    /// A path inside the home relative to it, as `~/...`.
    pub fn tilde(&self, path: &str) -> String {
        match path.strip_prefix(&self.home) {
            Some(rest) if rest.starts_with('/') && self.home != "/" => format!("~{rest}"),
            _ => path.to_owned(),
        }
    }
}

/// One file a session merged.
#[derive(Debug, Clone)]
pub struct Merge {
    /// The file, as a path inside the root.
    pub path: String,
    /// The layer of a settings file, if it came from one.
    pub layer: Option<Layer>,
    /// What the preprocessor made of it.
    pub output: Output,
    /// What the session's grammar made of that.
    pub parsed: Parsed,
}

/// Where the look selection ended in one pass.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LookChoice {
    /// The entry that supplied `regolith.look.path`, when one did.
    pub setting: Option<Definition>,
    /// The path the setting gave, as the session read it.
    pub setting_path: Option<Vec<u8>>,
    /// Whether the folder came from the setting (true) or from the
    /// default-look rule.
    pub from_setting: bool,
    /// The folder selected, when it is an existing directory.
    pub folder: Option<String>,
    /// The `root` file merged, when there was one.
    pub root: Option<String>,
}

/// Everything one session ends up with.
#[derive(Debug, Clone)]
pub struct Resolved {
    /// The session.
    pub session: Session,
    /// The modeled settings directories for this session.
    pub layers: Layers,
    /// The database after the last step.
    pub db: Database,
    /// The files merged, in order.
    pub merges: Vec<Merge>,
    /// The look selection of each pass: one for i3, two for sway.
    pub looks: Vec<LookChoice>,
}

impl Resolved {
    /// The look of the last pass.
    pub fn look(&self) -> &LookChoice {
        self.looks.last().expect("every session selects a look")
    }

    /// The entry the session's lookup returns for `key`: an entry stored
    /// under exactly that name, otherwise (X11 only) the best match of the
    /// resource manager.
    pub fn lookup(&self, key: &[u8]) -> Option<&Entry> {
        if self.session == Session::Sway {
            // trawld trims the key it is asked for, as it trims stored ones.
            let key = std::str::from_utf8(key).ok()?.trim_matches('\0').trim();
            return self.db.get(key.as_bytes());
        }
        if let Some(entry) = self.db.get(key) {
            return Some(entry);
        }
        if key.contains(&b'*') || key.contains(&b'?') {
            return None;
        }
        let name = xrm::best_match(self.db.entries().map(|e| e.definition.name.as_slice()), key)?;
        self.db.get(name)
    }

    /// Whether the window manager falls back to its default for `key`:
    /// nothing supplies it, or (sway) the value is empty.
    pub fn uses_default(&self, key: &[u8]) -> bool {
        match self.lookup(key) {
            None => true,
            Some(entry) => self.session == Session::Sway && entry.definition.value.is_empty(),
        }
    }
}

/// Resolves `session` for the tree `fs` with the given home.
pub fn resolve(fs: &RootFs, home: Option<&HomeFiles>, session: Session) -> Resolved {
    resolve_in(fs, home, session, &Layers::for_home(fs, home, session))
}

/// Resolves resources with the caller's already modeled settings directories.
pub fn resolve_in(
    fs: &RootFs,
    home: Option<&HomeFiles>,
    session: Session,
    layers: &Layers,
) -> Resolved {
    let mut resolver = Resolver {
        fs,
        home,
        layers,
        resolved: Resolved {
            session,
            layers: layers.clone(),
            db: Database::default(),
            merges: Vec::new(),
            looks: Vec::new(),
        },
    };
    match session {
        Session::Sway => resolver.sway(),
        _ => resolver.i3(),
    }
    resolver.resolved
}

struct Resolver<'a> {
    fs: &'a RootFs,
    home: Option<&'a HomeFiles>,
    layers: &'a Layers,
    resolved: Resolved,
}

impl Resolver<'_> {
    fn kind(&self, path: &str) -> FileKind {
        self.fs.kind(path).unwrap_or(FileKind::Missing)
    }

    fn options(&self, layout: Layout, with_include_dir: bool) -> Options {
        let include_dirs = if with_include_dir {
            self.layers
                .priority()
                .map(|(dir, _)| format!("{dir}/Xresources.d"))
                .collect()
        } else {
            Vec::new()
        };
        Options {
            layout,
            include_dirs,
            defines: match layout {
                Layout::Logical => vec![("COLOR".into(), "1".into())],
                Layout::Physical => Vec::new(),
            },
            stdin: layout == Layout::Physical,
        }
    }

    fn merge(&mut self, path: &str, options: &Options) {
        let Some(output) = cpp::preprocess(self.fs, path, options) else {
            return;
        };
        self.merge_output(path, output, options.layout, None, false);
    }

    /// Merges a file as `xrdb -nocpp` does.
    fn merge_unprocessed(&mut self, path: &str) {
        if let Some(output) = cpp::unprocessed(self.fs, path) {
            self.merge_output(path, output, Layout::Logical, None, false);
        }
    }

    fn merge_output(
        &mut self,
        path: &str,
        output: cpp::Output,
        layout: Layout,
        layer: Option<Layer>,
        discard_on_failure: bool,
    ) {
        let grammar = match layout {
            Layout::Logical => Grammar::Xrdb,
            Layout::Physical => Grammar::Trawl,
        };
        let parsed = db::parse(&output, grammar);
        if !discard_on_failure || output.fatal.is_none() {
            self.resolved.db.merge(&parsed.definitions);
        }
        self.resolved.merges.push(Merge {
            path: path.to_owned(),
            layer,
            output,
            parsed,
        });
    }

    fn merge_layers(&mut self, options: &Options) {
        for (dir, layer) in self.layers.priority().rev() {
            let path = format!("{dir}/Xresources");
            if let Some(output) = cpp::preprocess_layer(self.fs, &path, options) {
                self.merge_output(&path, output, options.layout, Some(layer), true);
            }
        }
    }

    fn merge_look(
        &mut self,
        setting: Option<Definition>,
        setting_path: Option<Vec<u8>>,
        options: &Options,
    ) {
        let mut choice = self.choose_look(setting, setting_path);
        if let Some(folder) = &choice.folder {
            let root = format!("{}/root", folder.trim_end_matches('/'));
            if let Some(output) = cpp::preprocess_layer(self.fs, &root, options) {
                let layer = self.layers.priority().find_map(|(dir, layer)| {
                    root.strip_prefix(dir)
                        .filter(|suffix| suffix.starts_with("/looks/"))
                        .map(|_| layer)
                });
                self.merge_output(&root, output, options.layout, layer, true);
                choice.root = Some(root);
            }
        }
        self.resolved.looks.push(choice);
    }

    fn i3(&mut self) {
        let plain = self.options(Layout::Logical, false);
        let with_dir = self.options(Layout::Logical, true);
        if self.kind(SYSTEM_RESOURCES) == FileKind::File {
            self.merge_unprocessed(SYSTEM_RESOURCES);
        }
        let names = self.fs.read_dir(SYSTEM_RESOURCES).unwrap_or_default();
        for name in names {
            let valid = !name.is_empty()
                && name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
            let path = format!("{SYSTEM_RESOURCES}/{name}");
            if valid && self.kind(&path) == FileKind::File {
                self.merge(&path, &plain);
            }
        }
        let home = self.home.cloned();
        if let Some(home) = &home {
            if self.kind(&home.xresources()) != FileKind::Missing {
                self.merge(&home.xresources(), &plain);
            }
        }
        self.merge_layers(&with_dir);
        let home_path = home.as_ref().map(HomeFiles::xresources);
        let dpi = self
            .resolved
            .merges
            .iter()
            .rev()
            .filter(|merge| {
                merge.output.fatal.is_none()
                    && (merge.layer.is_some() || home_path.as_deref() == Some(merge.path.as_str()))
            })
            .filter_map(|merge| {
                merge
                    .parsed
                    .definitions
                    .iter()
                    .rev()
                    .find(|def| def.name == b"Xft.dpi")
            })
            .find(|def| numeric_dpi(&def.value))
            .cloned();
        let setting = self
            .resolved
            .lookup(LOOK_KEY.as_bytes())
            .map(|e| e.definition.clone());
        let setting_path = setting.as_ref().map(|d| xrm::xlib_value(&d.value));
        self.merge_look(setting, setting_path, &with_dir);
        self.merge_layers(&with_dir);
        if let Some(dpi) = dpi {
            self.resolved.db.merge(&[dpi]);
        }
        self.resolved.db.rewrite(|name, value| {
            let mut line = name.to_vec();
            line.extend_from_slice(b":\t");
            line.extend_from_slice(value);
            let line = std::str::from_utf8(&line).ok()?;
            (matches_workspace_regex(line) && value.contains(&b'"')).then(|| single_quotes(value))
        });
    }

    fn sway(&mut self) {
        let plain = self.options(Layout::Physical, false);
        let with_dir = self.options(Layout::Physical, true);
        let home = self.home.cloned();
        if let Some(home) = &home {
            if self.kind(&home.xresources()) == FileKind::File {
                self.merge(&home.xresources(), &plain);
            }
        }
        for _ in 0..2 {
            self.merge_layers(&with_dir);
            let setting = self
                .resolved
                .db
                .get(LOOK_KEY.as_bytes())
                .map(|e| e.definition.clone());
            let setting_path = setting.as_ref().map(|d| d.value.clone());
            self.merge_look(setting, setting_path, &with_dir);
            self.merge_layers(&with_dir);
        }
        self.resolved.db.rewrite(|name, value| {
            let key = std::str::from_utf8(name).ok()?;
            (key.contains("wm.workspace.") && value.contains(&b'"')).then(|| single_quotes(value))
        });
    }

    /// The folder for a setting (or its absence): the setting's path when
    /// it has a readable root, otherwise the default look. The
    /// session scripts test the path from their working
    /// directory, the home, so a relative path is read from there.
    fn choose_look(
        &self,
        setting: Option<Definition>,
        setting_path: Option<Vec<u8>>,
    ) -> LookChoice {
        let as_dir = setting_path
            .as_deref()
            .and_then(|p| std::str::from_utf8(p).ok())
            .filter(|p| !p.is_empty())
            .and_then(|p| match (p.starts_with('/'), self.home) {
                (true, _) => cpp::resolve(self.fs, p),
                (false, Some(home)) => cpp::resolve(self.fs, &home.join(p)),
                (false, None) => None,
            })
            .filter(|p| readable_file(self.fs, &format!("{}/root", p.trim_end_matches('/'))));
        let (from_setting, candidate) = match as_dir {
            Some(dir) => (true, dir),
            None => (false, default_look(self.fs)),
        };
        let folder = (self.kind(&candidate) == FileKind::Dir).then_some(candidate);
        LookChoice {
            setting,
            setting_path,
            from_setting,
            folder,
            root: None,
        }
    }
}

fn numeric_dpi(value: &[u8]) -> bool {
    value.first().is_some_and(u8::is_ascii_digit)
        && value
            .iter()
            .all(|byte| byte.is_ascii_digit() || *byte == b'.')
        && value.iter().filter(|&&byte| byte == b'.').count() <= 1
}

/// The default look: the newest folder of [`LOOK_ROOT`] by birth time, or
/// by modification time when some folder reports no birth time; the
/// built-in default when there is no folder.
pub fn default_look(fs: &RootFs) -> String {
    newest_look(look_folders(fs, LOOK_ROOT), &|path, birth| {
        let host = fs.host_path(fs.canonical(path).ok().flatten()?).ok()?;
        let meta = std::fs::metadata(host).ok()?;
        let born = meta.created().ok().filter(|t| *t > SystemTime::UNIX_EPOCH);
        let modified = meta.modified().ok();
        if birth { born } else { modified }
    })
}

/// The newest of `folders` by `time(folder, true)`, its birth time, or by
/// `time(folder, false)`, its modification time, when some folder has no
/// birth time; the first folder when some has neither, and the built-in
/// default when there is no folder.
fn newest_look(folders: Vec<String>, time: &dyn Fn(&str, bool) -> Option<SystemTime>) -> String {
    let times = |birth: bool| -> Option<Vec<(SystemTime, String)>> {
        folders
            .iter()
            .map(|path| Some((time(path, birth)?, path.clone())))
            .collect()
    };
    // Without a time for every folder, the first folder.
    let mut dated = times(true).or_else(|| times(false)).unwrap_or_else(|| {
        folders
            .iter()
            .take(1)
            .map(|path| (SystemTime::UNIX_EPOCH, path.clone()))
            .collect()
    });
    // Newest first; among equal times the first name, as `ls -t` does.
    dated.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    dated
        .into_iter()
        .next()
        .map_or_else(|| BUILTIN_DEFAULT_LOOK.to_owned(), |(_, path)| path)
}

/// The look folders of a directory: entries not starting with `.` that are
/// directories (or links to one), by name.
pub fn look_folders(fs: &RootFs, dir: &str) -> Vec<String> {
    fs.read_dir(dir)
        .unwrap_or_default()
        .into_iter()
        .filter(|name| !name.starts_with('.'))
        .map(|name| format!("{}/{name}", dir.trim_end_matches('/')))
        .filter(|path| fs.kind(path).ok() == Some(FileKind::Dir))
        .collect()
}

/// Whether `line` contains a match of the regular expression
/// `wm.workspace.`, where `.` stands for any character.
fn matches_workspace_regex(line: &str) -> bool {
    let chars: Vec<char> = line.chars().collect();
    let pattern: Vec<Option<char>> = "wm.workspace."
        .chars()
        .map(|c| (c != '.').then_some(c))
        .collect();
    chars.windows(pattern.len()).any(|w| {
        w.iter()
            .zip(&pattern)
            .all(|(c, p)| p.is_none_or(|p| *c == p))
    })
}

fn single_quotes(value: &[u8]) -> Vec<u8> {
    value
        .iter()
        .map(|&b| if b == b'"' { b'\'' } else { b })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempTree;

    const HOME: &str = "/home/user";

    fn tree() -> TempTree {
        let tree = TempTree::new();
        tree.file(
            "/etc/X11/Xresources/x11-common",
            "#ifdef COLOR\n*customization: -color\n#endif\n",
        );
        tree.file("/etc/X11/Xresources/skip.me", "wm.skipped: 1\n");
        // Created first, so the default look is the newest folder.
        tree.file(
            "/usr/share/regolith-look/nord/root",
            "regolith.look: nord\nwm.gaps.inner.size: 7\n",
        );
        tree.file(
            "/usr/share/regolith-look/default/root",
            "regolith.look: default\nwm.gaps.inner.size: 5\n#include \"/usr/share/regolith-look/default/wm\"\n",
        );
        tree.file(
            "/usr/share/regolith-look/default/wm",
            "wm.workspace.01.name: 1: \"one\"\n",
        );
        tree.dir(&format!("{HOME}/.config/regolith3"));
        tree
    }

    fn value(r: &Resolved, key: &str) -> Option<String> {
        r.lookup(key.as_bytes())
            .map(|e| String::from_utf8_lossy(&e.definition.value).into_owned())
    }

    fn both(tree: &TempTree) -> (Resolved, Resolved) {
        let fs = RootFs::new(tree.root()).unwrap();
        let home = HomeFiles::new(HOME);
        (
            resolve(&fs, Some(&home), Session::I3),
            resolve(&fs, Some(&home), Session::Sway),
        )
    }

    #[test]
    fn load_order_and_quote_rewrite() {
        let tree = tree();
        tree.file(
            &format!("{HOME}/.Xresources"),
            "wm.gaps.inner.size: 1\nwm.only.x: x\n",
        );
        tree.file(
            &format!("{HOME}/.config/regolith3/Xresources"),
            "wm.user: u\n",
        );
        let (i3, sway) = both(&tree);
        assert_eq!(value(&i3, "customization").as_deref(), Some("-color"));
        assert_eq!(value(&i3, "wm.skipped"), None);
        assert_eq!(value(&i3, "wm.gaps.inner.size").as_deref(), Some("5"));
        assert_eq!(value(&sway, "wm.gaps.inner.size").as_deref(), Some("5"));
        assert_eq!(value(&sway, "customization"), None);
        assert_eq!(
            value(&i3, "wm.workspace.01.name").as_deref(),
            Some("1: 'one'")
        );
        assert_eq!(
            value(&sway, "wm.workspace.01.name").as_deref(),
            Some("1: 'one'")
        );
        let entry = i3.lookup(b"wm.gaps.inner.size").unwrap();
        assert_eq!(entry.overridden()[0].path, format!("{HOME}/.Xresources"));
        let files: Vec<&str> = sway.merges.iter().map(|m| m.path.as_str()).collect();
        assert_eq!(files.len(), 7);
        assert_eq!(
            i3.look().folder.as_deref(),
            Some("/usr/share/regolith-look/default")
        );
    }

    #[test]
    fn a_layered_look_and_its_includes_follow_the_resource_merge_order() {
        let tree = tree();
        let weak = "/etc/weak/regolith3";
        let strong = "/etc/strong/regolith3";
        let user = "/home/user/.config/regolith3";
        let look = format!("{strong}/looks/site");
        let root = format!("{look}/root");
        tree.file(
            &format!("{weak}/Xresources"),
            "wm.gaps.inner.size: 2\nwm.weak: kept\n",
        )
        .file(
            &format!("{strong}/Xresources"),
            format!("regolith.look.path: {look}\n#include <colors>\nXft.dpi: 126\nwm.gaps.inner.size: 7\n"),
        )
        .file(
            &root,
            "#include <look-colors>\nXft.dpi: 96\nwm.gaps.inner.size: 5\n",
        )
        .file(&format!("{weak}/Xresources.d/colors"), "wm.color: weak\n")
        .file(&format!("{strong}/Xresources.d/colors"), "wm.color: strong\n")
        .file(&format!("{user}/Xresources.d/colors"), "wm.color: user\n")
        .file(&format!("{weak}/Xresources.d/look-colors"), "wm.look-color: weak\n")
        .file(&format!("{strong}/Xresources.d/look-colors"), "wm.look-color: strong\n")
        .file(&format!("{user}/Xresources"), "wm.gaps.inner.size: 9\n");
        let fs = RootFs::new(tree.root()).unwrap();
        let home = HomeFiles::new("/home/user");
        let layers = Layers {
            administrators: vec![strong.into(), weak.into()],
            user: Some(user.into()),
        };
        for session in [Session::I3, Session::Sway] {
            let resources = resolve_in(&fs, Some(&home), session, &layers);
            assert_eq!(resources.look().root.as_deref(), Some(root.as_str()));
            let merge = resources.merges.iter().find(|m| m.path == root).unwrap();
            assert_eq!(merge.layer, Some(Layer::Administrator(strong.into())));
            for (key, expected) in [
                ("wm.gaps.inner.size", "9"),
                ("wm.color", "user"),
                ("wm.look-color", "strong"),
                ("wm.weak", "kept"),
                ("Xft.dpi", "126"),
            ] {
                assert_eq!(
                    value(&resources, key).as_deref(),
                    Some(expected),
                    "{session} {key}"
                );
            }
        }
    }

    #[test]
    fn a_quoted_or_loose_setting_selects_a_look_for_i3_only() {
        let tree = tree();
        tree.file(
            &format!("{HOME}/.config/regolith3/Xresources"),
            "regolith.look.path: \"/usr/share/regolith-look/nord\"\n",
        );
        let (i3, sway) = both(&tree);
        assert_eq!(value(&i3, "regolith.look").as_deref(), Some("nord"));
        assert!(i3.look().from_setting);
        assert_eq!(value(&sway, "regolith.look").as_deref(), Some("default"));
        assert!(!sway.look().from_setting);
        tree.file(
            &format!("{HOME}/.config/regolith3/Xresources"),
            "regolith*look.path: /usr/share/regolith-look/nord/\n",
        );
        let (i3, sway) = both(&tree);
        assert_eq!(value(&i3, "regolith.look").as_deref(), Some("nord"));
        assert_eq!(value(&sway, "regolith.look").as_deref(), Some("default"));
    }

    #[test]
    fn sway_follows_a_look_that_selects_another() {
        let tree = tree();
        tree.file(
            &format!("{HOME}/.Xresources"),
            format!("regolith.look.path: {HOME}/.config/regolith3/looks/a\n"),
        );
        tree.file(
            &format!("{HOME}/.config/regolith3/looks/a/root"),
            "regolith.look: a\nregolith.look.path: /usr/share/regolith-look/nord\nwm.only.a: 1\nwm.gaps.inner.size: 40\n",
        );
        let (i3, sway) = both(&tree);
        assert_eq!(value(&i3, "regolith.look").as_deref(), Some("a"));
        assert_eq!(value(&i3, "wm.gaps.inner.size").as_deref(), Some("40"));
        assert_eq!(value(&sway, "regolith.look").as_deref(), Some("nord"));
        assert_eq!(value(&sway, "wm.gaps.inner.size").as_deref(), Some("7"));
        assert_eq!(value(&sway, "wm.only.a").as_deref(), Some("1"));
        assert_eq!(sway.looks.len(), 2);
    }

    #[test]
    fn a_relative_look_path_is_read_from_the_home() {
        let tree = tree();
        tree.file(
            &format!("{HOME}/.config/regolith3/Xresources"),
            "regolith.look.path: .config/regolith3/looks/jb\n",
        );
        tree.file(
            &format!("{HOME}/.config/regolith3/looks/jb/root"),
            "regolith.look: jb\n",
        );
        let (i3, sway) = both(&tree);
        for session in [&i3, &sway] {
            assert!(session.look().from_setting);
            assert_eq!(value(session, "regolith.look").as_deref(), Some("jb"));
            assert_eq!(
                session.look().root,
                Some(format!("{HOME}/.config/regolith3/looks/jb/root"))
            );
        }
        // Without a home there is nothing to read it from.
        tree.file(
            "/etc/X11/Xresources/zz",
            "regolith.look.path: .config/regolith3/looks/jb\n",
        );
        let fs = RootFs::new(tree.root()).unwrap();
        let none = resolve(&fs, None, Session::I3);
        assert!(none.look().setting.is_some());
        assert!(!none.look().from_setting);
        // Nor does an empty or missing relative path name a folder.
        tree.file(
            &format!("{HOME}/.config/regolith3/Xresources"),
            "regolith.look.path: looks/gone\n",
        );
        let (i3, _) = both(&tree);
        assert!(!i3.look().from_setting);
    }

    #[test]
    fn a_folder_without_root_falls_back_to_default_look() {
        let tree = tree();
        tree.file(
            &format!("{HOME}/.config/regolith3/Xresources"),
            format!("regolith.look.path: {HOME}/mylook\n"),
        );
        tree.file(&format!("{HOME}/mylook/wm"), "wm.extra: x\n");
        let (i3, sway) = both(&tree);
        assert_eq!(value(&i3, "regolith.look").as_deref(), Some("default"));
        assert_eq!(value(&sway, "regolith.look").as_deref(), Some("default"));
        assert_eq!(
            i3.look().root.as_deref(),
            Some("/usr/share/regolith-look/default/root")
        );
    }

    #[test]
    fn empty_values_and_patterns_per_session() {
        let tree = tree();
        tree.file(
            &format!("{HOME}/.config/regolith3/Xresources"),
            "wm.empty:\nwm*gaps.outer.size: 3\n",
        );
        let (i3, sway) = both(&tree);
        assert!(!i3.uses_default(b"wm.empty"));
        assert!(sway.uses_default(b"wm.empty"));
        assert_eq!(value(&i3, "wm.gaps.outer.size").as_deref(), Some("3"));
        assert!(sway.uses_default(b"wm.gaps.outer.size"));
    }

    #[test]
    fn the_workspace_regex_matches_any_character() {
        assert!(matches_workspace_regex("wmXworkspace?01:\tx"));
        assert!(!matches_workspace_regex("wm.workspace"));
    }

    #[test]
    fn a_system_resources_file_is_merged_unpreprocessed() {
        // Fedora: /etc/X11/Xresources is one file.
        let tree = TempTree::new();
        tree.file(
            SYSTEM_RESOURCES,
            "! Fedora\nXft.dpi: 96\n#ifdef NEVER\nXft.hinting: true\n#endif\nlong: a\\\n  b\n",
        )
        .file("/usr/share/regolith-look/default/root", "Xft.dpi: 120\n")
        .file(&format!("{HOME}/.Xresources"), "Xft.hinting: false\n");
        let fs = RootFs::new(tree.root()).unwrap();
        let home = HomeFiles::new(HOME);
        let i3 = resolve(&fs, Some(&home), Session::I3);
        assert_eq!(i3.merges[0].path, SYSTEM_RESOURCES);
        // No preprocessor: the `#ifdef` does not hide the line, and the
        // look's value wins over the system file's.
        assert_eq!(value(&i3, "Xft.dpi").as_deref(), Some("120"));
        assert_eq!(value(&i3, "long").as_deref(), Some("a  b"));
        let hinting = i3.lookup(b"Xft.hinting").unwrap();
        assert_eq!(hinting.overridden()[0].path, SYSTEM_RESOURCES);
        assert_eq!(hinting.overridden()[0].line, 4);
        // The sway session does not read it.
        let sway = resolve(&fs, Some(&home), Session::Sway);
        assert!(sway.merges.iter().all(|m| m.path != SYSTEM_RESOURCES));
    }

    #[test]
    fn home_files_of_the_root_and_of_a_home() {
        let root = HomeFiles::new("/");
        assert_eq!(root.home, "/");
        assert_eq!(root.xresources(), "/.Xresources");
        assert_eq!(root.looks(), "/.config/regolith3/looks");
        assert!(root.contains("/etc/x"));
        assert_eq!(root.tilde("/etc/x"), "/etc/x");
        let home = HomeFiles::new("/home/user/");
        assert_eq!(home.home, HOME);
        assert_eq!(home.looks(), "/home/user/.config/regolith3/looks");
        assert!(home.contains(HOME) && home.contains("/home/user/a"));
        assert!(!home.contains("/home/username"));
        assert_eq!(home.tilde("/home/user/a"), "~/a");
        assert_eq!(home.tilde("/home/username"), "/home/username");
        assert_eq!(home.tilde("/etc/x"), "/etc/x");
    }

    #[test]
    fn without_a_home_only_the_system_files_and_the_look_are_read() {
        let tree = tree();
        let fs = RootFs::new(tree.root()).unwrap();
        let i3 = resolve(&fs, None, Session::I3);
        assert_eq!(value(&i3, "customization").as_deref(), Some("-color"));
        assert_eq!(value(&i3, "regolith.look").as_deref(), Some("default"));
        let sway = resolve(&fs, None, Session::Sway);
        assert_eq!(value(&sway, "regolith.look").as_deref(), Some("default"));
        // A pattern is no key: the resource manager matches only names.
        assert_eq!(i3.lookup(b"wm*inner.size"), None);
    }

    #[test]
    fn files_that_cannot_be_read_are_not_merged() {
        use std::os::unix::fs::PermissionsExt;
        let tree = tree();
        // A directory where the user's file would be, and a system file
        // nobody may read.
        tree.dir(&format!("{HOME}/.Xresources"));
        let fs = RootFs::new(tree.root()).unwrap();
        let home = HomeFiles::new(HOME);
        let i3 = resolve(&fs, Some(&home), Session::I3);
        assert!(
            i3.merges
                .iter()
                .all(|m| m.path != format!("{HOME}/.Xresources"))
        );
        let tree = TempTree::new();
        tree.file(SYSTEM_RESOURCES, "Xft.dpi: 96\n");
        let path = tree.path(SYSTEM_RESOURCES);
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
        // Root reads it anyway; anyone else cannot.
        let readable = std::fs::read(&path).is_ok();
        let fs = RootFs::new(tree.root()).unwrap();
        let i3 = resolve(&fs, None, Session::I3);
        assert_eq!(value(&i3, "Xft.dpi").is_some(), readable);
    }

    #[test]
    fn the_newest_look_by_birth_then_by_modification() {
        let at = |s: u64| SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(s);
        let folders = || vec!["/l/b".to_owned(), "/l/a".to_owned(), "/l/c".to_owned()];
        // Newest birth wins; equal times go to the first name.
        let born = |path: &str, _: bool| Some(at(if path == "/l/c" { 10 } else { 20 }));
        assert_eq!(newest_look(folders(), &born), "/l/a");
        // One folder without a birth time: modification times decide.
        let modified = |path: &str, birth: bool| match (path, birth) {
            ("/l/c", true) => None,
            ("/l/c", false) => Some(at(30)),
            _ => Some(at(5)),
        };
        assert_eq!(newest_look(folders(), &modified), "/l/c");
        // No time at all: the first folder; no folder: the built-in one.
        assert_eq!(newest_look(folders(), &|_, _| None), "/l/b");
        assert_eq!(newest_look(Vec::new(), &born), BUILTIN_DEFAULT_LOOK);
    }
}
