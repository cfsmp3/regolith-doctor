//! Cursor loader paths, inheritance and Xcursor files.

use std::collections::BTreeSet;
use std::io::{self, Read, Seek, SeekFrom};

use doctor_core::session::join;
use doctor_core::{FileKind, RootFs};

use crate::desktop::expand_home;

pub(super) fn home_dirs(home: Option<&str>) -> Vec<String> {
    home.into_iter()
        .flat_map(|home| [join(home, ".local/share/icons"), join(home, ".icons")])
        .collect()
}

pub(super) fn directories(home: Option<&str>, replacement: Option<&str>) -> Vec<String> {
    match replacement {
        Some(path) => path
            .split(':')
            .filter(|entry| !entry.is_empty())
            .map(|entry| expand_home(home, entry))
            .filter(|entry| entry.starts_with('/') && !entry.split('/').any(|part| part == ".."))
            .collect(),
        None => {
            let mut dirs = home_dirs(home);
            dirs.extend(["/usr/share/icons".into(), "/usr/share/pixmaps".into()]);
            dirs
        }
    }
}

fn component(name: &str) -> bool {
    !name.is_empty() && name != "." && name != ".." && !name.contains(['/', '\0'])
}

/// The first inheritance declaration, its line and the names in order.
pub(super) fn inheritance(text: &str) -> Option<(u32, &str, Vec<&str>)> {
    text.lines().enumerate().find_map(|(index, line)| {
        let (key, value) = line.split_once('=')?;
        if key.trim() != "Inherits" {
            return None;
        }
        let names = value
            .split(|ch: char| matches!(ch, ',' | ';' | ':') || ch.is_ascii_whitespace())
            .filter(|name| !name.is_empty())
            .collect();
        Some((u32::try_from(index + 1).ok()?, line, names))
    })
}

fn genuine(fs: &RootFs, path: &str) -> bool {
    let Ok(Some(mut file)) = fs.open(path) else {
        return false;
    };
    let mut magic = [0; 4];
    file.read_exact(&mut magic).is_ok() && &magic == b"Xcur"
}

fn entries(fs: &RootFs, path: &str) -> impl Iterator<Item = String> {
    fs.read_dir(path).unwrap_or_default().into_iter()
}

pub(super) struct Search<'a> {
    fs: &'a RootFs,
    dirs: Vec<String>,
}

impl<'a> Search<'a> {
    pub(super) fn new(fs: &'a RootFs, dirs: Vec<String>) -> Self {
        Self { fs, dirs }
    }

    fn cursor_dirs(&self, theme: &str) -> impl Iterator<Item = String> {
        self.dirs
            .iter()
            .map(move |dir| join(dir, &format!("{theme}/cursors")))
    }

    pub(super) fn has_cursors(&self) -> bool {
        self.dirs.iter().any(|dir| {
            entries(self.fs, dir).any(|theme| {
                let path = join(dir, &format!("{theme}/cursors"));
                entries(self.fs, &path).any(|name| genuine(self.fs, &join(&path, &name)))
            })
        })
    }

    fn index(&self, theme: &str) -> Option<(String, String)> {
        self.dirs.iter().find_map(|dir| {
            let path = join(dir, &format!("{theme}/index.theme"));
            if self.fs.kind(&path).ok() != Some(FileKind::File) {
                return None;
            }
            let text = self
                .fs
                .read_to_string(&path)
                .ok()
                .flatten()
                .unwrap_or_default();
            Some((path, text))
        })
    }

    pub(super) fn theme_source(&self, theme: &str) -> Option<(String, Option<u32>)> {
        if let Some((path, text)) = self.index(theme) {
            return Some((
                path,
                Some(inheritance(&text).map_or(1, |(line, _, _)| line)),
            ));
        }
        self.cursor_dirs(theme).find_map(|dir| {
            entries(self.fs, &dir).find_map(|name| {
                let path = join(&dir, &name);
                self.fs.open(&path).ok().flatten().map(|_| (path, None))
            })
        })
    }

    /// The directories to try for a name, depth first through the first
    /// index of each theme. X11 adds the default theme at the end.
    pub(super) fn chain(&self, theme: &str, fallback: bool) -> Vec<String> {
        let mut pending = Vec::new();
        if fallback {
            pending.push("default".to_owned());
        }
        pending.push(theme.to_owned());
        let mut seen = BTreeSet::new();
        let mut paths = Vec::new();
        while let Some(theme) = pending.pop() {
            if !component(&theme) || !seen.insert(theme.clone()) {
                continue;
            }
            paths.extend(self.cursor_dirs(&theme));
            if let Some((_, text)) = self.index(&theme) {
                if let Some((_, _, names)) = inheritance(&text) {
                    pending.extend(names.into_iter().rev().map(str::to_owned));
                }
            }
        }
        paths
    }

    pub(super) fn find(&self, chain: &[String], names: &[&str]) -> Option<String> {
        names.iter().find_map(|name| {
            chain.iter().find_map(|dir| {
                let path = join(dir, name);
                genuine(self.fs, &path).then_some(path)
            })
        })
    }
}

const IMAGE_TYPE: u32 = 0xfffd0002;

fn word(bytes: &[u8]) -> u32 {
    u32::from_le_bytes(bytes.try_into().expect("four-byte Xcursor word"))
}

pub(super) fn nominal_sizes(mut file: impl Read + Seek) -> io::Result<Vec<u32>> {
    let mut header = [0; 16];
    file.read_exact(&mut header)?;
    let offset = word(&header[4..8]);
    if &header[..4] != b"Xcur" || offset < 16 {
        return Ok(Vec::new());
    }
    file.seek(SeekFrom::Start(u64::from(offset)))?;
    let mut sizes = Vec::new();
    let mut entry = [0; 12];
    for _ in 0..word(&header[12..16]) {
        file.read_exact(&mut entry)?;
        if word(&entry[..4]) == IMAGE_TYPE {
            sizes.push(word(&entry[4..8]));
        }
    }
    Ok(sizes)
}

pub(super) fn unavailable(sizes: &[u32], requested: f64) -> Option<u32> {
    let distance = |nominal| (f64::from(nominal) - requested).abs();
    let nearest = sizes
        .iter()
        .copied()
        .min_by(|a, b| distance(*a).total_cmp(&distance(*b)))?;
    (5.0 * distance(nearest) > requested).then_some(nearest)
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use doctor_core::testutil::TempTree;

    use super::*;

    #[test]
    fn cursor_order_inheritance_fallback_and_magic() {
        let tree = TempTree::new();
        tree.file("/first/A/index.theme", "[Icon Theme]\n");
        tree.file("/second/A/index.theme", "Inherits=B\n");
        tree.file("/second/B/cursors/hand", "Xcur");
        tree.file("/second/default/cursors/hand", "Xcur");
        tree.file("/first/A/cursors/arrow", "bad");
        tree.file("/second/A/cursors/arrow", "Xcur");
        let fs = RootFs::new(tree.root()).unwrap();
        let search = Search::new(&fs, vec!["/first".into(), "/second".into()]);
        assert!(search.has_cursors());
        assert_eq!(
            search
                .find(&search.chain("A", false), &["arrow"])
                .as_deref(),
            Some("/second/A/cursors/arrow")
        );
        assert_eq!(search.find(&search.chain("A", false), &["hand"]), None);
        assert_eq!(
            search.find(&search.chain("A", true), &["hand"]).as_deref(),
            Some("/second/default/cursors/hand")
        );

        tree.file("/first/A/index.theme", "Inherits=B\n");
        tree.file("/second/B/index.theme", "Inherits=A\n");
        tree.file("/first/A/cursors/arrow", "Xcur");
        let chain = search.chain("A", false);
        assert_eq!(chain.len(), 4);
        assert_eq!(
            search.find(&chain, &["arrow"]).as_deref(),
            Some("/first/A/cursors/arrow")
        );
        assert_eq!(
            search.find(&chain, &["hand"]).as_deref(),
            Some("/second/B/cursors/hand")
        );
        assert!(!Search::new(&fs, vec!["/no-icons".into()]).has_cursors());
    }

    #[test]
    fn toc_order_and_distance() {
        let mut bytes = b"Xcur".to_vec();
        for word in [
            16u32, 1, 4, IMAGE_TYPE, 50, 64, 0, 40, 64, IMAGE_TYPE, 24, 64, IMAGE_TYPE, 30, 64,
        ] {
            bytes.extend(word.to_le_bytes());
        }
        let sizes = nominal_sizes(Cursor::new(bytes)).unwrap();
        assert_eq!(sizes, [50, 24, 30]);
        assert_eq!(unavailable(&sizes, 65.0), Some(50));
        assert_eq!(unavailable(&[50, 30], 40.0), Some(50));
        assert_eq!(unavailable(&[24], 30.0), None);
        assert_eq!(unavailable(&[24], 31.0), Some(24));
    }

    #[test]
    fn home_alias_compares_the_first_name() {
        let (line, _, names) = inheritance("[Icon Theme]\nInherits=DMZ-White,Adwaita\n").unwrap();
        assert_eq!(line, 2);
        assert_eq!(names.first(), Some(&"DMZ-White"));
    }

    #[test]
    fn inheritance_ignores_other_keys_and_later_declarations() {
        let (_, written, names) =
            inheritance("Name=Example\n Inherits = A; B:C D\nInherits=Other\n").unwrap();
        assert_eq!(written, " Inherits = A; B:C D");
        assert_eq!(names, ["A", "B", "C", "D"]);
    }

    #[test]
    fn an_explicit_search_path_keeps_only_safe_absolute_directories() {
        assert_eq!(
            directories(
                Some("/home/user"),
                Some(":~/.icons:relative:/a/../b:/srv/icons::")
            ),
            ["/home/user/.icons", "/srv/icons"]
        );
        assert_eq!(
            directories(None, None),
            ["/usr/share/icons", "/usr/share/pixmaps"]
        );
    }

    #[test]
    fn a_bad_cursor_header_or_truncated_table_has_no_usable_size() {
        let mut header = b"Xcur".to_vec();
        for word in [16u32, 1, 1] {
            header.extend(word.to_le_bytes());
        }
        assert_eq!(
            nominal_sizes(Cursor::new(&header)).unwrap_err().kind(),
            io::ErrorKind::UnexpectedEof
        );
        header[4] = 12;
        assert!(nominal_sizes(Cursor::new(&header)).unwrap().is_empty());
        assert_eq!(unavailable(&[], 24.0), None);
    }
}
