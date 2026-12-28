//! File-backed default-application lookup for one session.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use doctor_core::session::desktop::{self, DesktopEntry, KeyFile, Refusal};
use doctor_core::session::programs::{self, Resolution};
use doctor_core::session::{DEFAULT_CONFIG_DIRS, Inputs, SessionModel, apps};
use doctor_core::{CheckError, Evidence, RootFs};

const DEFAULT: &str = "Default Applications";
const ADDED: &str = "Added Associations";
const REMOVED: &str = "Removed Associations";
const CACHE: &str = "MIME Cache";

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Source {
    pub path: String,
    pub line: Option<u32>,
}

impl Source {
    pub fn new(path: impl Into<String>, line: impl Into<Option<u32>>) -> Self {
        Self {
            path: path.into(),
            line: line.into(),
        }
    }

    pub fn evidence(&self, note: impl Into<String>) -> Evidence {
        super::at(&self.path, self.line).with_note(note)
    }
}

#[derive(Debug)]
pub(super) struct Answer {
    pub id: String,
    pub source: Source,
    pub kind: Association,
    pub parent: Option<Source>,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Association {
    Default,
    Added,
    Cache,
    Desktop,
}

struct Ids {
    values: Vec<String>,
    source: Source,
}

struct List {
    path: String,
    text: String,
}

impl List {
    fn read(fs: &RootFs, dir: &str, name: &str) -> Result<Option<Self>, CheckError> {
        let path = format!("{dir}/{name}");
        Ok(fs.read_to_string(&path)?.map(|text| Self { path, text }))
    }

    fn ids(&self, value: &str, line: u32) -> Ids {
        Ids {
            values: desktop::string_list(value),
            source: Source::new(&self.path, line),
        }
    }

    fn first(&self, wanted: Option<&str>, mime: &str) -> Option<Ids> {
        let mut group = None;
        for (i, raw) in self.text.lines().enumerate() {
            let line = raw.trim();
            if let Some(header) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
                group = Some(header);
            } else if wanted.is_none() || wanted == group {
                if let Some((key, value)) = line.split_once('=') {
                    if key.trim_end() == mime {
                        return Some(self.ids(value.trim_start(), i as u32 + 1));
                    }
                }
            }
        }
        None
    }

    fn glib(&self, group: &str, mime: &str) -> Option<Ids> {
        let parsed = KeyFile::parse_group(self.text.as_bytes(), group);
        let entry = parsed.valid.then(|| parsed.get(mime)).flatten()?;
        Some(self.ids(&entry.value, entry.line))
    }
}

#[derive(Default)]
struct Directory {
    lists: Vec<List>,
    plain: Option<List>,
    legacy: Option<List>,
    cache: Option<List>,
    configuration: bool,
}

impl Directory {
    fn read(
        fs: &RootFs,
        dir: &str,
        desktops: &[String],
        configuration: bool,
    ) -> Result<Self, CheckError> {
        let mut lists = Vec::new();
        for desktop in desktops {
            if let Some(list) = List::read(
                fs,
                dir,
                &format!("{}-mimeapps.list", desktop.to_lowercase()),
            )? {
                lists.push(list);
            }
        }
        let mut directory = Self {
            lists,
            plain: List::read(fs, dir, "mimeapps.list")?,
            configuration,
            ..Self::default()
        };
        if !configuration {
            directory.legacy = List::read(fs, dir, "defaults.list")?;
            directory.cache = List::read(fs, dir, "mimeinfo.cache")?;
        }
        Ok(directory)
    }

    fn mimeapps(&self) -> impl Iterator<Item = &List> {
        self.lists.iter().chain(&self.plain)
    }

    fn glib_defaults<'a>(&'a self, mime: &'a str) -> impl Iterator<Item = Ids> + 'a {
        self.mimeapps()
            .chain(&self.legacy)
            .filter_map(move |list| list.glib(DEFAULT, mime))
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Rejection {
    Hidden(Source),
    Failed(Source, String),
    Invalid(Source),
    Missing,
}

pub(super) struct Programs<'a> {
    pub fs: &'a RootFs,
    pub path: Option<Vec<String>>,
    home: Option<&'a str>,
}

impl<'a> Programs<'a> {
    pub fn new(inputs: &'a Inputs, model: &SessionModel) -> Self {
        Self {
            fs: &inputs.fs,
            path: model.wm_path(),
            home: inputs.home.as_deref(),
        }
    }

    pub fn resolve(&self, name: &str) -> Resolution {
        programs::resolve(self.fs, name, self.path.as_deref()).unwrap_or(Resolution::Unknown)
    }

    pub fn found(&self, name: &str) -> Option<String> {
        match self.resolve(name) {
            Resolution::Found(path) => Some(path),
            _ => None,
        }
    }

    pub fn in_home(&self, path: &str) -> bool {
        self.home
            .is_some_and(|home| Path::new(path).starts_with(home))
    }

    pub fn packaged(&self, name: &str) -> Option<String> {
        let dirs: Vec<_> = self
            .path
            .as_ref()?
            .iter()
            .filter(|dir| !self.in_home(dir))
            .cloned()
            .collect();
        match programs::resolve(self.fs, name, Some(&dirs)) {
            Ok(Resolution::Found(path)) => Some(path),
            _ => None,
        }
    }
}

pub(super) struct Lookup<'a> {
    pub programs: Programs<'a>,
    directories: Vec<Directory>,
    application_dirs: Vec<String>,
    parents: BTreeMap<String, Vec<(String, Source)>>,
    entries: BTreeMap<String, Vec<DesktopEntry>>,
}

impl<'a> Lookup<'a> {
    pub fn read(inputs: &'a Inputs, model: &SessionModel) -> Result<Self, CheckError> {
        let fs = &inputs.fs;
        let apps = apps::dirs(inputs, model);
        let mut directories = Vec::new();
        for dir in inputs
            .in_home(".config")
            .into_iter()
            .chain(model.session_dirs("XDG_CONFIG_DIRS", DEFAULT_CONFIG_DIRS))
        {
            directories.push(Directory::read(fs, &dir, &model.desktops, true)?);
        }
        let mut parents: BTreeMap<String, Vec<_>> = BTreeMap::new();
        for dir in &apps {
            directories.push(Directory::read(fs, dir, &model.desktops, false)?);
            let path = format!("{}/mime/subclasses", dir.trim_end_matches("/applications"));
            if let Some(text) = fs.read_to_string(&path)? {
                for (i, line) in text.lines().enumerate() {
                    let mut words = line.split_whitespace();
                    if let (Some(child), Some(parent), None) =
                        (words.next(), words.next(), words.next())
                    {
                        parents
                            .entry(child.to_owned())
                            .or_default()
                            .push((parent.to_owned(), Source::new(&path, i as u32 + 1)));
                    }
                }
            }
        }
        let mut entries = BTreeMap::new();
        for (id, paths) in apps::files(fs, &apps)? {
            let mut copies = Vec::new();
            for path in paths {
                let bytes = fs.read(&path)?.unwrap_or_default();
                copies.push(DesktopEntry::new(path, &bytes));
            }
            entries.insert(id, copies);
        }
        Ok(Self {
            programs: Programs::new(inputs, model),
            directories,
            application_dirs: apps,
            entries,
            parents,
        })
    }

    fn copies(&self, id: &str) -> &[DesktopEntry] {
        self.entries.get(id).map_or(&[], Vec::as_slice)
    }

    fn entry_source(entry: &DesktopEntry, key: &str) -> Source {
        Source::new(
            &entry.path,
            entry
                .keys
                .get(key)
                .map(|v| v.line)
                .or(entry.keys.group_line),
        )
    }

    fn failure(&self, entry: &DesktopEntry) -> Option<Rejection> {
        let found = |p: &str| self.programs.found(p).is_some();
        let failure = match entry.load(&found) {
            Err(Refusal::TryExec) => (
                "TryExec",
                format!(
                    "TryExec program {} is missing",
                    entry.keys.string("TryExec").unwrap_or_default()
                ),
            ),
            Err(_) => return Some(Rejection::Invalid(Self::entry_source(entry, "Type"))),
            Ok(()) if !entry.program().is_some_and(|p| found(&p)) => (
                "Exec",
                format!(
                    "Exec program {} is missing",
                    entry.program().unwrap_or_default()
                ),
            ),
            Ok(()) => return None,
        };
        Some(Rejection::Failed(
            Self::entry_source(entry, failure.0),
            failure.1,
        ))
    }

    pub fn gtk(&self, id: &str) -> Result<(), Rejection> {
        let mut first = None;
        for entry in self.copies(id) {
            if let Some(failure) = self.failure(entry) {
                first.get_or_insert(failure);
            } else if entry.flag("Hidden") {
                return Err(Rejection::Hidden(Self::entry_source(entry, "Hidden")));
            } else {
                return Ok(());
            }
        }
        Err(first.unwrap_or(Rejection::Missing))
    }

    fn glib_loads(&self, id: &str) -> bool {
        self.copies(id)
            .iter()
            .any(|entry| self.failure(entry).is_none())
    }

    fn xdg_loads(&self, id: &str) -> bool {
        self.copies(id)
            .first()
            .and_then(DesktopEntry::program)
            .is_some_and(|name| self.programs.found(&name).is_some())
    }

    fn entries_in_search_order(&self) -> impl Iterator<Item = (&String, &DesktopEntry)> {
        self.application_dirs.iter().flat_map(|dir| {
            self.entries.iter().flat_map(move |(id, copies)| {
                copies.iter().filter_map(move |entry| {
                    Path::new(&entry.path)
                        .starts_with(dir)
                        .then_some((id, entry))
                })
            })
        })
    }

    pub fn unresolved_config(&self, mime: &str) -> Option<(Source, String)> {
        self.directories
            .iter()
            .filter(|dir| dir.configuration)
            .flat_map(Directory::mimeapps)
            .filter_map(|list| list.first(Some(DEFAULT), mime))
            .find(|ids| !ids.values.iter().any(|id| self.xdg_loads(id)))
            .map(|ids| (ids.source, ids.values.join(";")))
    }

    pub fn xdg(&self, mime: &str) -> Option<Answer> {
        for ids in self
            .directories
            .iter()
            .flat_map(Directory::mimeapps)
            .filter_map(|list| list.first(Some(DEFAULT), mime))
        {
            if let Some(id) = ids.values.into_iter().find(|id| self.xdg_loads(id)) {
                return Some(Answer {
                    id,
                    source: ids.source,
                    kind: Association::Default,
                    parent: None,
                });
            }
        }
        for (list, kind) in self.directories.iter().flat_map(|dir| {
            [
                (&dir.legacy, Association::Default),
                (&dir.cache, Association::Cache),
            ]
        }) {
            if let Some(ids) = list.as_ref().and_then(|list| list.first(None, mime)) {
                if let Some(id) = ids.values.into_iter().next().filter(|id| !id.is_empty()) {
                    return Some(Answer {
                        id,
                        source: ids.source,
                        kind,
                        parent: None,
                    });
                }
            }
        }

        let mut best = None;
        let mut preference = i32::MIN;
        for (id, entry) in self.entries_in_search_order() {
            if !entry
                .keys
                .list("MimeType")
                .is_some_and(|types| types.iter().any(|ty| ty == mime))
            {
                continue;
            }
            let score = entry
                .keys
                .string("InitialPreference")
                .and_then(|s| s.trim().parse().ok())
                .unwrap_or(0);
            if best.is_none() || score > preference {
                preference = score;
                best = Some(Answer {
                    id: id.clone(),
                    source: Self::entry_source(entry, "MimeType"),
                    kind: Association::Desktop,
                    parent: None,
                });
            }
        }
        best
    }

    pub fn binary_entry(&self, binary: &str) -> Option<Answer> {
        let path = self.programs.found(binary)?;
        let canonical = self.programs.fs.canonical(&path).ok().flatten()?;
        let basename = canonical.file_name()?.to_str()?;
        for (id, entry) in self.entries_in_search_order() {
            if entry.flag("Hidden")
                || !entry
                    .keys
                    .get("Exec")
                    .is_some_and(|key| key.value.contains(basename))
            {
                continue;
            }
            let Some(exec) = entry.program().and_then(|p| self.programs.found(&p)) else {
                continue;
            };
            if self.programs.fs.canonical(&exec).ok().flatten().as_ref() == Some(&canonical) {
                return Some(Answer {
                    id: id.clone(),
                    source: Self::entry_source(entry, "Exec"),
                    kind: Association::Desktop,
                    parent: None,
                });
            }
        }
        None
    }

    fn types<'b>(&'b self, mime: &'b str) -> Vec<(&'b str, Option<&'b Source>)> {
        let mut queue = vec![(mime, None)];
        let mut seen = BTreeSet::from([mime]);
        let mut i = 0;
        while i < queue.len() {
            let (ty, original) = queue[i];
            if let Some(parents) = self.parents.get(ty) {
                for (parent, source) in parents {
                    if seen.insert(parent.as_str()) {
                        queue.push((parent, original.or(Some(source))));
                    }
                }
            }
            i += 1;
        }
        queue
    }

    pub fn glib(&self, mime: &str) -> Option<Answer> {
        let mut removed = BTreeMap::new();
        for (ty, parent) in self.types(mime) {
            if let Some(answer) = self
                .directories
                .iter()
                .flat_map(|dir| dir.glib_defaults(ty))
                .find_map(|ids| {
                    self.glib_answer(ids, Association::Default, parent, &BTreeMap::new())
                })
            {
                return Some(answer);
            }
            for dir in &self.directories {
                Self::add_removals(dir, ty, &mut removed);
                for (list, group, kind) in [
                    (&dir.plain, ADDED, Association::Added),
                    (&dir.cache, CACHE, Association::Cache),
                ] {
                    if let Some(answer) = list
                        .as_ref()
                        .and_then(|list| list.glib(group, ty))
                        .and_then(|ids| self.glib_answer(ids, kind, parent, &removed))
                    {
                        return Some(answer);
                    }
                }
            }
        }
        None
    }

    fn glib_answer(
        &self,
        ids: Ids,
        kind: Association,
        parent: Option<&Source>,
        removed: &BTreeMap<String, Source>,
    ) -> Option<Answer> {
        let id = ids
            .values
            .into_iter()
            .find(|id| !removed.contains_key(id) && self.glib_loads(id))?;
        Some(Answer {
            id,
            source: ids.source,
            kind,
            parent: parent.cloned(),
        })
    }

    fn add_removals(dir: &Directory, ty: &str, removed: &mut BTreeMap<String, Source>) {
        if let Some(ids) = dir.plain.as_ref().and_then(|list| list.glib(REMOVED, ty)) {
            for id in ids.values {
                removed.entry(id).or_insert_with(|| ids.source.clone());
            }
        }
    }

    pub fn removal(&self, mime: &str, id: &str) -> Option<Source> {
        // Defaults take precedence over removals, and a removal can only
        // suppress an association in the same or a later directory.
        let mut removed = BTreeMap::new();
        for (ty, _) in self.types(mime) {
            for dir in &self.directories {
                if dir.glib_defaults(ty).any(|ids| {
                    ids.values
                        .iter()
                        .any(|value| value == id && self.glib_loads(id))
                }) {
                    return None;
                }
            }
            for dir in &self.directories {
                Self::add_removals(dir, ty, &mut removed);
                let mut lists = [(&dir.plain, ADDED), (&dir.cache, CACHE)].into_iter();
                if lists.any(|(list, group)| {
                    list.as_ref()
                        .and_then(|list| list.glib(group, ty))
                        .is_some_and(|ids| ids.values.iter().any(|value| value == id))
                }) {
                    return removed.remove(id).filter(|_| self.glib_loads(id));
                }
            }
        }
        None
    }

    pub fn shared_home_choice(&self, home: &str, names: &[String], mime: &str) -> Option<Source> {
        let dir = self.directories.first()?;
        dir.lists
            .iter()
            .filter(|list| {
                names.iter().any(|name| {
                    list.path == format!("{home}/{}-mimeapps.list", name.to_lowercase())
                })
            })
            .find_map(|list| list.glib(DEFAULT, mime).map(|ids| ids.source))
    }
}
