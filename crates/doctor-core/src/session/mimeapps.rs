//! Default application lookup from the session's MIME association lists.

use std::collections::{BTreeMap, HashSet};

use super::autostart;
use super::desktop::{DesktopEntry, KeyFile, string_list};
use super::{DEFAULT_CONFIG_DIRS, DEFAULT_DATA_DIRS, Inputs, SessionModel, apps, join, programs};
use crate::rootfs::FsError;

const DEFAULTS: &str = "Default Applications";
const ADDITIONS: &str = "Added Associations";
const REMOVALS: &str = "Removed Associations";
const CACHE: &str = "MIME Cache";

/// One candidate and the list entry that names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    /// Desktop-file ID.
    pub id: String,
    /// MIME association list.
    pub path: String,
    /// Line giving the association.
    pub line: u32,
}

/// The candidate that loaded and the desktop file selected for it.
#[derive(Debug, PartialEq, Eq)]
pub struct Handler {
    /// The application and its association.
    pub candidate: Candidate,
    /// Path of the loadable copy.
    pub desktop_file: String,
}

/// Resolution of a MIME type, retaining the stated preference for diagnostics.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Resolution {
    /// The highest-ranked explicit default, if present.
    pub first_default: Option<Candidate>,
    /// The selected application, if one loads.
    pub handler: Option<Handler>,
}

/// Data home followed by the session's system data directories.
pub fn data_dirs(inputs: &Inputs, model: &SessionModel) -> Vec<String> {
    let home = model
        .env
        .session_value("XDG_DATA_HOME")
        .filter(|path| path.starts_with('/'))
        .map(str::to_owned)
        .or_else(|| inputs.in_home(".local/share"));
    let mut seen = HashSet::new();
    home.into_iter()
        .chain(model.session_dirs("XDG_DATA_DIRS", DEFAULT_DATA_DIRS))
        .filter(|dir| seen.insert(dir.trim_end_matches('/').to_owned()))
        .collect()
}

#[derive(Default)]
struct Rules {
    defaults: Vec<Candidate>,
    associations: Vec<Candidate>,
    blocked: HashSet<String>,
}

impl Rules {
    fn add(&mut self, path: &str, entry: &super::desktop::Entry, group: &str) {
        for id in string_list(&entry.value)
            .into_iter()
            .filter(|id| !id.is_empty())
        {
            if group == REMOVALS {
                self.blocked.insert(id);
            } else if group == DEFAULTS {
                self.defaults.push(Candidate {
                    id,
                    path: path.to_owned(),
                    line: entry.line,
                });
            } else if !self.blocked.contains(&id) {
                self.associations.push(Candidate {
                    id,
                    path: path.to_owned(),
                    line: entry.line,
                });
            }
        }
    }
}

/// MIME preferences for a single session, ready to resolve several types.
pub struct Lookup<'a> {
    inputs: &'a Inputs,
    path: Option<Vec<String>>,
    data: Vec<String>,
    applications: Vec<String>,
    rules: BTreeMap<String, Rules>,
    files: Option<BTreeMap<String, Vec<String>>>,
    loaded: BTreeMap<String, Option<String>>,
}

impl<'a> Lookup<'a> {
    /// Reads the MIME lists from the directories used by this session.
    pub fn read(inputs: &'a Inputs, model: &SessionModel) -> Result<Self, FsError> {
        let data = data_dirs(inputs, model);
        let applications: Vec<_> = data.iter().map(|dir| join(dir, "applications")).collect();
        let config = model
            .config_home(inputs)
            .into_iter()
            .chain(model.session_dirs("XDG_CONFIG_DIRS", DEFAULT_CONFIG_DIRS));
        let desktop_names = model.env.session_value("XDG_CURRENT_DESKTOP");
        let desktops: Vec<_> = desktop_names.map_or_else(
            || model.desktops.iter().map(String::as_str).collect(),
            |names| names.split(':').collect(),
        );
        let desktops: Vec<_> = desktops
            .into_iter()
            .filter(|name| !name.is_empty() && !name.contains('/'))
            .map(str::to_ascii_lowercase)
            .collect();
        let mut lookup = Self {
            inputs,
            path: model.session_path(),
            data,
            applications: applications.clone(),
            rules: BTreeMap::new(),
            files: None,
            loaded: BTreeMap::new(),
        };
        for (dir, is_data) in config
            .map(|dir| (dir, false))
            .chain(applications.into_iter().map(|dir| (dir, true)))
        {
            for desktop in &desktops {
                lookup.read_list(
                    &join(&dir, &format!("{desktop}-mimeapps.list")),
                    &[DEFAULTS],
                )?;
            }
            lookup.read_list(
                &join(&dir, "mimeapps.list"),
                &[DEFAULTS, ADDITIONS, REMOVALS],
            )?;
            if is_data {
                lookup.read_list(&join(&dir, "defaults.list"), &[DEFAULTS])?;
                lookup.read_list(
                    &join(&dir, "mimeinfo.cache"),
                    &[DEFAULTS, ADDITIONS, CACHE, REMOVALS],
                )?;
            }
        }
        Ok(lookup)
    }

    fn read_list(&mut self, path: &str, groups: &[&str]) -> Result<(), FsError> {
        if let Some(bytes) = self.inputs.fs.read(path)? {
            for group in groups {
                let file = KeyFile::parse_group(&bytes, group);
                if !file.valid {
                    continue;
                }
                for (mime, entry) in &file.keys {
                    self.rules
                        .entry(mime.clone())
                        .or_default()
                        .add(path, entry, group);
                }
            }
        }
        Ok(())
    }

    /// Resolves a type using defaults before associations, then MIME parents.
    pub fn resolve(&mut self, mime: &str) -> Result<Resolution, FsError> {
        let mut resolution = Resolution::default();
        let own = self.resolve_type(mime, &mut resolution)?;
        if own || mime == "inode/directory" {
            return Ok(resolution);
        }
        for parent in related_types(self.inputs, &self.data, mime)? {
            if self.resolve_type(&parent, &mut resolution)? {
                break;
            }
        }
        Ok(resolution)
    }

    fn resolve_type(&mut self, mime: &str, resolution: &mut Resolution) -> Result<bool, FsError> {
        let Some(rules) = self.rules.get(mime) else {
            return Ok(false);
        };
        if resolution.first_default.is_none() {
            resolution.first_default = rules.defaults.first().cloned();
        }
        let mut seen = HashSet::new();
        let candidates: Vec<_> = rules
            .defaults
            .iter()
            .chain(&rules.associations)
            .filter(|candidate| seen.insert(&candidate.id))
            .cloned()
            .collect();
        for candidate in candidates {
            if !self.loaded.contains_key(&candidate.id) {
                if self.files.is_none() {
                    self.files = Some(apps::files(&self.inputs.fs, &self.applications)?);
                }
                let entries = self
                    .files
                    .as_ref()
                    .and_then(|files| files.get(&candidate.id));
                let mut loadable = None;
                for path in entries.into_iter().flatten() {
                    let Some(bytes) = self.inputs.fs.read(path)? else {
                        continue;
                    };
                    let entry = DesktopEntry::new(path, &bytes);
                    if loads(self.inputs, &entry, self.path.as_deref())? {
                        loadable = Some(path.clone());
                        break;
                    }
                }
                self.loaded.insert(candidate.id.clone(), loadable);
            }
            if let Some(desktop_file) = self.loaded.get(&candidate.id).and_then(Option::as_ref) {
                resolution.handler = Some(Handler {
                    candidate,
                    desktop_file: desktop_file.clone(),
                });
                return Ok(true);
            }
        }
        Ok(false)
    }
}

fn loads(inputs: &Inputs, entry: &DesktopEntry, path: Option<&[String]>) -> Result<bool, FsError> {
    if !autostart::loads(inputs, entry, path)? {
        return Ok(false);
    }
    let Some(exec) = entry.keys.string("Exec").filter(|exec| !exec.is_empty()) else {
        return Ok(true);
    };
    let Some(program) = super::desktop::command_program(&exec) else {
        return Ok(false);
    };
    Ok(programs::resolve(&inputs.fs, &program, path)?.may_exist())
}

fn related_types(inputs: &Inputs, data: &[String], mime: &str) -> Result<Vec<String>, FsError> {
    let mut aliases = BTreeMap::new();
    let mut parents: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for directory in data {
        for (path, is_alias) in [("mime/aliases", true), ("mime/subclasses", false)] {
            let Some(text) = inputs.fs.read_to_string(join(directory, path))? else {
                continue;
            };
            for line in text.lines() {
                let mut words = line.split_ascii_whitespace();
                let (Some(from), Some(to)) = (words.next(), words.next()) else {
                    continue;
                };
                if is_alias {
                    aliases
                        .entry(from.to_owned())
                        .or_insert_with(|| to.to_owned());
                } else {
                    parents
                        .entry(from.to_owned())
                        .or_default()
                        .push(to.to_owned());
                }
            }
        }
    }
    let mut types = vec![mime.to_owned()];
    let mut seen = HashSet::from([mime.to_owned()]);
    let mut index = 0;
    while let Some(current) = types.get(index) {
        let next: Vec<_> = aliases
            .get(current)
            .into_iter()
            .chain(parents.get(current).into_iter().flatten())
            .filter(|kind| seen.insert((*kind).clone()))
            .cloned()
            .collect();
        types.extend(next);
        index += 1;
    }
    types.remove(0);
    Ok(types)
}

#[cfg(test)]
mod tests {
    use super::super::SPECS;
    use super::*;
    use crate::testutil::TempTree;
    use crate::{Context, RootFs};

    const MIME: &str = "inode/directory";
    const HOME: &str = "/home/user";
    const APP: &str = "[Desktop Entry]\nType=Application\n";

    fn lookup(tree: &TempTree) -> Resolution {
        tree.dir(HOME)
            .file("/etc/environment", "PATH=/usr/bin:/bin\n");
        let mut cx = Context::new(RootFs::new(tree.root()).unwrap());
        cx.home = Some(HOME.into());
        let inputs = Inputs::read(&cx).unwrap();
        let model = SessionModel::build(&inputs, &SPECS[0]).unwrap();
        Lookup::read(&inputs, &model)
            .unwrap()
            .resolve(MIME)
            .unwrap()
    }

    #[test]
    fn unresolved_types_follow_aliases_and_parents_without_retrying_cycles() {
        let tree = TempTree::new();
        tree.file(
            "/home/user/.local/share/mime/aliases",
            "#\nx-content/disc x-content/optical\nx-content/optical x-content/disc\n",
        )
        .file(
            "/usr/share/mime/subclasses",
            "x-content/optical x-content/media\nx-content/media x-content/device\n",
        )
        .file(
            "/home/user/.config/mimeapps.list",
            "[Default Applications]\nx-content/disc=missing.desktop;\n\
             [Added Associations]\nx-content/device=viewer.desktop;viewer.desktop;\n\
             inode/directory=viewer.desktop;\n",
        )
        .file("/home/user/.config/regolith-mimeapps.list", "[invalid\n")
        .file("/etc/environment", "PATH=/usr/bin:/bin\n")
        .file("/usr/share/applications/viewer.desktop", APP);
        let mut cx = Context::new(RootFs::new(tree.root()).unwrap());
        cx.home = Some(HOME.into());
        let inputs = Inputs::read(&cx).unwrap();
        let mut model = SessionModel::build(&inputs, &SPECS[0]).unwrap();
        model.env.session.remove("XDG_CURRENT_DESKTOP");
        let mut lookup = Lookup::read(&inputs, &model).unwrap();
        let resolved = lookup.resolve("x-content/disc").unwrap();
        assert_eq!(resolved.first_default.unwrap().id, "missing.desktop");
        let chosen = resolved.handler.unwrap();
        assert_eq!(chosen.candidate.id, "viewer.desktop");
        assert_eq!(chosen.candidate.line, 4);
        assert_eq!(
            chosen.desktop_file,
            "/usr/share/applications/viewer.desktop"
        );
        let folder = lookup.resolve(MIME).unwrap().handler.unwrap();
        assert_eq!(folder.desktop_file, chosen.desktop_file);
        assert_eq!(
            lookup.resolve("x-content/unknown").unwrap(),
            Resolution::default()
        );
    }

    #[test]
    fn skips_a_desktop_file_removed_after_discovery() {
        let tree = TempTree::new();
        let preferred = "/home/user/.local/share/applications/viewer.desktop";
        let fallback = "/usr/share/applications/viewer.desktop";
        tree.file(
            "/home/user/.config/mimeapps.list",
            "[Default Applications]\ninode/directory=files.desktop;\nx-content/video-dvd=viewer.desktop;\n",
        )
        .file("/usr/share/applications/files.desktop", APP)
        .file(preferred, APP)
        .file(fallback, APP);
        let mut cx = Context::new(RootFs::new(tree.root()).unwrap());
        cx.home = Some(HOME.into());
        let inputs = Inputs::read(&cx).unwrap();
        let model = SessionModel::build(&inputs, &SPECS[0]).unwrap();
        let mut lookup = Lookup::read(&inputs, &model).unwrap();
        assert_eq!(
            lookup.resolve(MIME).unwrap().handler.unwrap().candidate.id,
            "files.desktop"
        );
        std::fs::remove_file(tree.path(preferred)).unwrap();
        let resolved = lookup.resolve("x-content/video-dvd").unwrap();
        assert_eq!(resolved.handler.unwrap().desktop_file, fallback);
    }

    #[test]
    fn session_desktops_precede_the_generic_file_in_the_same_directory() {
        let tree = TempTree::new();
        tree.file(
            "/home/user/.config/mimeapps.list",
            "[Default Applications]\ninode/directory=plain.desktop;\n",
        )
        .file(
            "/home/user/.config/gnome-flashback-mimeapps.list",
            "[Default Applications]\ninode/directory=flashback.desktop;\n",
        )
        .file(
            "/home/user/.config/regolith-mimeapps.list",
            "[Default Applications]\ninode/directory=regolith.desktop;\n",
        )
        .file("/usr/share/applications/plain.desktop", APP)
        .file("/usr/share/applications/flashback.desktop", APP)
        .file("/usr/share/applications/regolith.desktop", APP);
        assert_eq!(
            lookup(&tree).handler.unwrap().candidate.id,
            "regolith.desktop"
        );
    }

    #[test]
    fn defaults_precede_associations_and_removals_block_later_additions() {
        let tree = TempTree::new();
        tree.file(
            "/home/user/.config/mimeapps.list",
            "[Removed Associations]\ninode/directory=removed.desktop;\n",
        )
        .file(
            "/usr/share/applications/mimeapps.list",
            "[Added Associations]\ninode/directory=removed.desktop;added.desktop;\n",
        )
        .file(
            "/usr/share/applications/defaults.list",
            "[Default Applications]\ninode/directory=default.desktop;\n",
        )
        .file(
            "/usr/share/applications/mimeinfo.cache",
            "[MIME Cache]\ninode/directory=cached.desktop;\n",
        )
        .file("/usr/share/applications/default.desktop", APP)
        .file("/usr/share/applications/removed.desktop", APP)
        .file("/usr/share/applications/added.desktop", APP)
        .file("/usr/share/applications/cached.desktop", APP);
        assert_eq!(
            lookup(&tree).handler.unwrap().candidate.id,
            "default.desktop"
        );
        tree.file(
            "/usr/share/applications/defaults.list",
            "[Added Associations]\ninode/directory=removed.desktop;\n",
        );
        assert_eq!(lookup(&tree).handler.unwrap().candidate.id, "added.desktop");
    }

    #[test]
    fn tries_the_next_copy_and_rejects_unloadable_defaults() {
        let tree = TempTree::new();
        let association = "/home/user/.config/mimeapps.list";
        let system = "/usr/share/applications/preferred.desktop";
        tree.file(
            association,
            "[Default Applications]\ninode/directory=preferred.desktop;fallback.desktop;\n",
        )
        .file(
            "/home/user/.local/share/applications/preferred.desktop",
            "[Desktop Entry]\nHidden=true\n",
        )
        .file("/usr/share/applications/fallback.desktop", APP);
        assert_eq!(
            lookup(&tree).handler.unwrap().candidate.id,
            "fallback.desktop"
        );
        for text in [
            "[Wrong]\n[Desktop Entry]\nType=Application\n",
            "[Desktop Entry]\nType=Link\n",
            "[Desktop Entry]\nType=Application\nTryExec=missing\n",
            "[Desktop Entry]\nType=Application\nExec=missing %f\n",
            "[Desktop Entry]\nType=Application\nExec=\"incomplete\n",
        ] {
            tree.file(system, text);
            let resolution = lookup(&tree);
            assert_eq!(resolution.first_default.unwrap().id, "preferred.desktop");
            assert_eq!(
                resolution.handler.unwrap().candidate.id,
                "fallback.desktop",
                "{text}"
            );
        }
        tree.file(system, format!("{APP}Hidden=true\nOnlyShowIn=Other;\n"));
        let handler = lookup(&tree).handler.unwrap();
        assert_eq!(handler.candidate.id, "preferred.desktop");
        assert_eq!(handler.desktop_file, system);
    }
}
