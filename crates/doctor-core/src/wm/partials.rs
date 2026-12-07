//! The partials `/usr/bin/regolith-wm-partials` puts in force.
//!
//! The helper reads four folders in this order: the shipped common and
//! session folders under `/usr/share/regolith`, then the user's
//! `common-wm` and session folders under `~/.config/regolith3`. A user
//! partial takes the place of every shipped partial of exactly its name,
//! in the slot of the first; an empty user file or a link chain ending at
//! `/dev/null` switches the shipped partial off; the session folder's entry
//! wins over the common one when it counts; user partials named like no
//! shipped one follow, the common folder's first.

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

use crate::rootfs::{FileKind, MAX_LINKS, RootFs};

/// One of the four partial folders.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Folder {
    /// `/usr/share/regolith/common/config.d`.
    ShippedCommon,
    /// `/usr/share/regolith/<wm>/config.d`.
    ShippedSession,
    /// `~/.config/regolith3/common-wm/config.d`.
    UserCommon,
    /// `~/.config/regolith3/<wm>/config.d`.
    UserSession,
}

impl Folder {
    /// Whether the folder is a shipped one.
    pub fn is_shipped(self) -> bool {
        matches!(self, Folder::ShippedCommon | Folder::ShippedSession)
    }
}

/// Remnants of ucf, dpkg, patch and editors, which the helper never reads.
pub const IGNORED_SUFFIXES: [&str; 14] = [
    ".ucf-dist",
    ".ucf-new",
    ".ucf-old",
    ".dpkg-tmp",
    ".dpkg-dist",
    ".dpkg-new",
    ".dpkg-old",
    ".tmp",
    ".rej",
    ".orig",
    ".bak",
    ".swo",
    ".swp",
    "~",
];

/// Whether a name is a leftover: both starting and ending in `#`, or
/// ending in one of [`IGNORED_SUFFIXES`].
pub fn leftover_name(name: &str) -> bool {
    (name.len() > 1 && name.starts_with('#') && name.ends_with('#'))
        || IGNORED_SUFFIXES.iter().any(|s| name.ends_with(s))
}

/// Whether the helper ignores a name: a leftover, or a name starting with
/// `.`.
pub fn ignored_name(name: &str) -> bool {
    name.starts_with('.') || leftover_name(name)
}

/// How a user entry counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UserEntry {
    /// A readable, non-empty regular file or a link chain ending at one.
    Fragment,
    /// An empty regular file, or a link chain ending at `/dev/null`.
    SwitchOff,
}

/// Why the helper does not load an entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Passed {
    /// A shipped partial a user partial replaces.
    Replaced,
    /// A shipped partial a user switch-off turns off.
    SwitchedOff,
    /// A name the helper ignores.
    IgnoredName,
    /// A user entry that does not count, or that loses to the session
    /// folder's entry of the same name.
    PassedOver,
}

/// A partial in force.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InForce {
    /// Its path, folder and name.
    pub path: String,
    /// Its folder.
    pub folder: Folder,
    /// The shipped partials it replaces, in reading order.
    pub replaces: Vec<String>,
}

/// What the helper makes of the four folders.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Selection {
    /// The partials in force, in order.
    pub in_force: Vec<InForce>,
    /// Entries not loaded, folder by folder in byte order of names.
    pub passed: Vec<(String, Folder, Passed)>,
    /// The user switch-offs that turn shipped partials off, in the order
    /// of the first partial each turns off.
    pub switch_offs: Vec<InForce>,
}

fn lexical_join(base: &Path, target: &Path) -> PathBuf {
    let mut out = if target.has_root() {
        PathBuf::from("/")
    } else {
        base.to_owned()
    };
    for component in target.components() {
        match component {
            Component::Normal(part) => out.push(part),
            Component::ParentDir => {
                out.pop();
            }
            Component::RootDir | Component::CurDir | Component::Prefix(_) => {}
        }
    }
    out
}

/// Whether the link chain starting at `path` ends at `/dev/null`, followed
/// inside the root without needing `/dev/null` to exist there.
pub fn leads_to_dev_null(fs: &RootFs, path: &str) -> bool {
    let mut current = PathBuf::from(path);
    for _ in 0..=MAX_LINKS {
        if current == Path::new("/dev/null") {
            return true;
        }
        let Ok(Some(target)) = fs.link_target(&current) else {
            return fs.canonical(&current).ok().flatten().as_deref()
                == Some(Path::new("/dev/null"));
        };
        let parent = current.parent().unwrap_or(Path::new("/")).to_owned();
        let base = fs.canonical(&parent).ok().flatten().unwrap_or(parent);
        current = lexical_join(&base, &target);
    }
    false
}

fn user_entry(fs: &RootFs, path: &str) -> Option<UserEntry> {
    if !fs.is_link(path).ok()? {
        if fs.kind(path).ok()? != FileKind::File {
            return None;
        }
        let bytes = fs.read(path).ok()??;
        return Some(if bytes.is_empty() {
            UserEntry::SwitchOff
        } else {
            UserEntry::Fragment
        });
    }
    if leads_to_dev_null(fs, path) {
        return Some(UserEntry::SwitchOff);
    }
    let bytes = fs.read(path).ok()??;
    (!bytes.is_empty()).then_some(UserEntry::Fragment)
}

/// The helper's choice for the folders `dirs` (shipped common, shipped
/// session, user common, user session; the user ones absent without a
/// home).
pub fn select(fs: &RootFs, dirs: &[(Folder, Option<String>)]) -> Selection {
    let mut selection = Selection::default();
    let mut shipped: Vec<(String, String, Folder)> = Vec::new();
    let mut user: [BTreeMap<String, (String, UserEntry)>; 2] = Default::default();
    for (folder, dir) in dirs {
        let Some(dir) = dir else { continue };
        for name in fs.read_dir(dir).unwrap_or_default() {
            let path = format!("{dir}/{name}");
            if ignored_name(&name) {
                selection.passed.push((path, *folder, Passed::IgnoredName));
                continue;
            }
            if folder.is_shipped() {
                if fs.kind(&path).ok() == Some(FileKind::File)
                    && fs.read(&path).ok().flatten().is_some()
                {
                    shipped.push((name, path, *folder));
                }
                continue;
            }
            let layer = usize::from(*folder == Folder::UserSession);
            match user_entry(fs, &path) {
                Some(entry) => {
                    user[layer].insert(name, (path, entry));
                }
                None => selection.passed.push((path, *folder, Passed::PassedOver)),
            }
        }
    }
    let mut winners = user[0].clone();
    winners.extend(user[1].clone());
    // The common entries that lose to a session entry of the same name.
    for (name, (path, _)) in &user[0] {
        if winners.get(name).is_some_and(|(p, _)| p != path) {
            selection
                .passed
                .push((path.clone(), Folder::UserCommon, Passed::PassedOver));
        }
    }
    let mut placed: BTreeMap<String, usize> = BTreeMap::new();
    for (name, path, folder) in &shipped {
        match winners.get(name) {
            None => selection.in_force.push(InForce {
                path: path.clone(),
                folder: *folder,
                replaces: Vec::new(),
            }),
            Some((user_path, entry)) => {
                let reason = match entry {
                    UserEntry::Fragment => Passed::Replaced,
                    UserEntry::SwitchOff => Passed::SwitchedOff,
                };
                selection.passed.push((path.clone(), *folder, reason));
                let list = match entry {
                    UserEntry::Fragment => &mut selection.in_force,
                    UserEntry::SwitchOff => &mut selection.switch_offs,
                };
                match placed.get(name) {
                    Some(&at) => list[at].replaces.push(path.clone()),
                    None => {
                        placed.insert(name.clone(), list.len());
                        let user_folder = if user[1].contains_key(name) {
                            Folder::UserSession
                        } else {
                            Folder::UserCommon
                        };
                        list.push(InForce {
                            path: user_path.clone(),
                            folder: user_folder,
                            replaces: vec![path.clone()],
                        });
                    }
                }
            }
        }
    }
    let shipped_names: Vec<&str> = shipped.iter().map(|(n, _, _)| n.as_str()).collect();
    for (layer, folder) in [(0, Folder::UserCommon), (1, Folder::UserSession)] {
        for (name, (path, entry)) in &user[layer] {
            if !shipped_names.contains(&name.as_str())
                && winners.get(name).is_some_and(|(p, _)| p == path)
                && *entry == UserEntry::Fragment
            {
                selection.in_force.push(InForce {
                    path: path.clone(),
                    folder,
                    replaces: Vec::new(),
                });
            }
        }
    }
    let order = |f: &Folder| *f as u8;
    selection
        .passed
        .sort_by(|a, b| order(&a.1).cmp(&order(&b.1)).then_with(|| a.0.cmp(&b.0)));
    selection
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempTree;

    const SC: &str = "/usr/share/regolith/common/config.d";
    const SS: &str = "/usr/share/regolith/i3/config.d";
    const UC: &str = "/home/u/.config/regolith3/common-wm/config.d";
    const US: &str = "/home/u/.config/regolith3/i3/config.d";

    fn dirs() -> Vec<(Folder, Option<String>)> {
        vec![
            (Folder::ShippedCommon, Some(SC.into())),
            (Folder::ShippedSession, Some(SS.into())),
            (Folder::UserCommon, Some(UC.into())),
            (Folder::UserSession, Some(US.into())),
        ]
    }

    fn names(selection: &Selection) -> Vec<String> {
        selection.in_force.iter().map(|p| p.path.clone()).collect()
    }

    #[test]
    fn the_helper_rules_hold() {
        let t = TempTree::new();
        t.file(&format!("{SC}/10_a"), "a\n")
            .file(&format!("{SC}/20_b"), "b\n")
            .file(&format!("{SS}/20_b"), "b2\n")
            .file(&format!("{SS}/30_c"), "")
            .file(&format!("{SS}/40_d"), "d\n")
            .file(&format!("{SS}/50_e~"), "e\n")
            .file(&format!("{UC}/20_b"), "mine\n")
            .file(&format!("{UC}/60_x"), "x\n")
            .file(&format!("{US}/60_x"), "")
            .file(&format!("{UC}/70_y"), "y\n")
            .file(&format!("{US}/40_d"), "")
            .file(&format!("{US}/empty-target"), "")
            .link(&format!("{US}/80_link"), "empty-target")
            .link(&format!("{US}/10_a"), "../../../../../../dev/null")
            .dir(&format!("{US}/90_dir"));
        let fs = RootFs::new(t.root()).unwrap();
        let s = select(&fs, &dirs());
        assert_eq!(
            names(&s),
            [
                format!("{UC}/20_b"),
                format!("{SS}/30_c"),
                format!("{UC}/70_y")
            ]
        );
        assert_eq!(
            s.in_force[0].replaces,
            [format!("{SC}/20_b"), format!("{SS}/20_b")]
        );
        let passed: Vec<(String, Passed)> = s
            .passed
            .iter()
            .map(|(p, _, r)| (p.rsplit('/').next().unwrap().to_owned(), *r))
            .collect();
        assert_eq!(
            passed,
            [
                ("10_a".into(), Passed::SwitchedOff),
                ("20_b".into(), Passed::Replaced),
                ("20_b".into(), Passed::Replaced),
                ("40_d".into(), Passed::SwitchedOff),
                ("50_e~".into(), Passed::IgnoredName),
                ("60_x".into(), Passed::PassedOver),
                ("80_link".into(), Passed::PassedOver),
                ("90_dir".into(), Passed::PassedOver),
            ]
        );
    }

    #[test]
    fn leftover_names() {
        assert!(leftover_name("30_navigation~"));
        assert!(leftover_name("#x#"));
        assert!(!leftover_name("#"));
        assert!(!leftover_name("30_navigation.disabled"));
        assert!(ignored_name(".hidden"));
        assert!(!leftover_name(".hidden"));
    }

    #[test]
    fn links_to_dev_null_absolute_or_in_a_loop() {
        let t = TempTree::new();
        t.link(&format!("{US}/10_abs"), "/dev/null")
            .link(&format!("{US}/20_dot"), "./../config.d/./10_abs")
            .link(&format!("{US}/30_a"), "30_b")
            .link(&format!("{US}/30_b"), "30_a")
            .dir(&format!("{SS}/40_dir"));
        let fs = RootFs::new(t.root()).unwrap();
        assert!(leads_to_dev_null(&fs, &format!("{US}/10_abs")));
        assert!(leads_to_dev_null(&fs, &format!("{US}/20_dot")));
        assert!(!leads_to_dev_null(&fs, &format!("{US}/30_a")));
        // A directory among the shipped partials is no partial.
        assert!(names(&select(&fs, &dirs())).is_empty());
    }
}
