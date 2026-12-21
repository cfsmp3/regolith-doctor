//! Resource values and XKB environment variables, read literally from
//! files.
//!
//! - A resource comes from a `name: value` line of a settings layer's
//!   `Xresources`: the name starts in the first column
//!   and runs up to the first colon, with no blank in it; the value is the
//!   rest of the line without the spaces and tabs around it. The last line
//!   naming a key wins. Nothing is preprocessed: lines of any other form,
//!   comments and preprocessor lines included, are skipped.
//! - `XKB_DEFAULT_LAYOUT`, `XKB_DEFAULT_VARIANT`, `XKB_DEFAULT_OPTIONS` and
//!   `XKB_DEFAULT_MODEL` come from `NAME=VALUE` lines, the value bare (no
//!   blank, quote or `$`) or in one pair of `"` or `'` quotes (no `$` and
//!   not the quote inside), from the user's `~/.config/regolith3/sway/env`,
//!   then `~/.config/environment.d/*.conf` (files by the byte order of their
//!   names, dotfiles skipped, a later file beating an earlier one), then
//!   `/etc/environment`. The session script's layered exports apply after
//!   these reads. Within a file the last line wins. No variable of the
//!   doctor's own environment is consulted.

use std::collections::BTreeMap;

use crate::Session;
use crate::rootfs::{FileKind, FsError, RootFs};
use crate::session::settings::{Layer, Layers};

/// The user's resource file, relative to the home.
pub const XRESOURCES: &str = ".config/regolith3/Xresources";

/// The XKB variables, in the order the keyboard model uses them.
pub const XKB_VARIABLES: [&str; 4] = [
    "XKB_DEFAULT_LAYOUT",
    "XKB_DEFAULT_VARIANT",
    "XKB_DEFAULT_OPTIONS",
    "XKB_DEFAULT_MODEL",
];

/// A value and the line that gave it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Assignment {
    /// The value.
    pub value: String,
    /// The file, as a path inside the root.
    pub path: String,
    /// Its line, counted from 1.
    pub line: u32,
    /// The settings layer of a literal resource, if any.
    pub layer: Option<Layer>,
}

/// The resources of one home.
#[derive(Debug, Clone, Default)]
pub struct Resources {
    values: BTreeMap<String, Assignment>,
}

impl Resources {
    /// Reads i3's literal settings from the inspected root and home.
    pub fn load(fs: &RootFs, home: Option<&str>) -> Result<Resources, FsError> {
        let home = home.map(crate::xres::session::HomeFiles::new);
        Self::load_layers(fs, &Layers::for_home(fs, home.as_ref(), Session::I3))
    }

    /// Reads literal resources for one session, weakest layer first.
    pub fn load_layers(fs: &RootFs, layers: &Layers) -> Result<Resources, FsError> {
        let mut values = BTreeMap::new();
        for (dir, layer) in layers.priority().rev() {
            let path = format!("{dir}/Xresources");
            let Ok(Some(bytes)) = read_file(fs, &path) else {
                continue;
            };
            let text = String::from_utf8_lossy(&bytes);
            for (index, line) in text.split('\n').enumerate() {
                if let Some((name, value)) = resource_line(line) {
                    values.insert(
                        name.to_owned(),
                        Assignment {
                            value: value.to_owned(),
                            path: path.clone(),
                            line: index as u32 + 1,
                            layer: Some(layer.clone()),
                        },
                    );
                }
            }
        }
        Ok(Resources { values })
    }

    /// The line that sets a resource, if any.
    pub fn get(&self, name: &str) -> Option<&Assignment> {
        self.values.get(name)
    }

    /// A resource's value, or `default` when no line sets it.
    pub fn value_or<'a>(&'a self, name: &str, default: &'a str) -> &'a str {
        self.get(name).map_or(default, |a| a.value.as_str())
    }
}

/// `name: value` with the name in the first column; `None` for any other
/// line.
fn resource_line(line: &str) -> Option<(&str, &str)> {
    let (name, value) = line.split_once(':')?;
    if name.is_empty() || name.contains([' ', '\t']) {
        return None;
    }
    Some((name, value.trim_matches([' ', '\t'])))
}

/// A regular file's bytes (links resolved); `None` for anything else.
pub(crate) fn read_file(fs: &RootFs, path: &str) -> Result<Option<Vec<u8>>, FsError> {
    if fs.kind(path)? != FileKind::File {
        return Ok(None);
    }
    fs.read(path)
}

/// `NAME=VALUE` with an acceptable value; `None` for any other line.
fn env_line(line: &str) -> Option<(&str, &str)> {
    let (name, value) = line.split_once('=')?;
    if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
        return None;
    }
    let inner = ['"', '\'']
        .into_iter()
        .find_map(|q| {
            let inner = value.strip_prefix(q)?.strip_suffix(q)?;
            (!inner.contains(q)).then_some(inner)
        })
        .or_else(|| {
            (!value.contains(|c: char| c.is_whitespace() || c == '"' || c == '\'')).then_some(value)
        })?;
    (!inner.contains('$')).then_some((name, inner))
}

/// The XKB variables a session's environment rule gives, each with the
/// line that set it.
pub fn xkb_environment(
    fs: &RootFs,
    home: Option<&str>,
) -> Result<BTreeMap<&'static str, Assignment>, FsError> {
    // Weakest first, so that a later file overwrites an earlier one.
    let mut files = vec!["/etc/environment".to_owned()];
    if let Some(home) = home {
        let home = home.trim_end_matches('/');
        let dir = format!("{home}/.config/environment.d");
        if fs.kind(&dir)? == FileKind::Dir {
            for name in fs.read_dir(&dir)? {
                if !name.starts_with('.') && name.ends_with(".conf") {
                    files.push(format!("{dir}/{name}"));
                }
            }
        }
        files.push(format!("{home}/.config/regolith3/sway/env"));
    }
    let mut found = BTreeMap::new();
    for path in files {
        let mut assignments = assignments(fs, &path)?;
        for variable in XKB_VARIABLES {
            if let Some(assignment) = assignments.remove(variable) {
                found.insert(variable, assignment);
            }
        }
    }
    let home = home.map(crate::xres::session::HomeFiles::new);
    let layers = Layers::for_home(fs, home.as_ref(), Session::Sway);
    for (dir, layer) in layers.priority().rev() {
        let path = format!("{dir}/sway/env");
        let Ok(Some(bytes)) = read_file(fs, &path) else {
            continue;
        };
        for (line, name, value) in crate::session::env::session_exports(&bytes) {
            if let Some(&variable) = XKB_VARIABLES.iter().find(|&&variable| name == variable) {
                found.insert(
                    variable,
                    Assignment {
                        value: value.to_owned(),
                        path: path.clone(),
                        line,
                        layer: Some(layer.clone()),
                    },
                );
            }
        }
    }
    Ok(found)
}

/// The `NAME=VALUE` lines of a file, in the grammar of the environment
/// files: the last line for each name. A missing file, or one that is not
/// a regular file, assigns nothing.
pub fn assignments(fs: &RootFs, path: &str) -> Result<BTreeMap<String, Assignment>, FsError> {
    let mut found = BTreeMap::new();
    let Some(bytes) = read_file(fs, path)? else {
        return Ok(found);
    };
    let text = String::from_utf8_lossy(&bytes);
    for (index, line) in text.split('\n').enumerate() {
        if let Some((name, value)) = env_line(line) {
            found.insert(
                name.to_owned(),
                Assignment {
                    value: value.to_owned(),
                    path: path.to_owned(),
                    line: index as u32 + 1,
                    layer: None,
                },
            );
        }
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempTree;

    #[test]
    fn resource_lines_are_literal() {
        assert_eq!(resource_line("a.b: x y \t"), Some(("a.b", "x y")));
        assert_eq!(resource_line("a.b:x:y"), Some(("a.b", "x:y")));
        assert_eq!(resource_line(" a.b: x"), None);
        assert_eq!(resource_line("a b: x"), None);
        assert_eq!(resource_line("#define X 1"), None);
        assert_eq!(resource_line("! a.b: x"), None);
        let tree = TempTree::new();
        tree.file("/h/.config/regolith3/Xresources", "a: 1\nb: 2\na: 3\n");
        let fs = RootFs::new(tree.root()).unwrap();
        let resources = Resources::load(&fs, Some("/h")).unwrap();
        assert_eq!(resources.get("a").unwrap().value, "3");
        assert_eq!(resources.get("a").unwrap().line, 3);
        assert_eq!(resources.value_or("c", "d"), "d");
        assert_eq!(resources.value_or("b", "d"), "2");
    }

    #[test]
    fn environment_lines_and_precedence() {
        assert_eq!(env_line("A=b"), Some(("A", "b")));
        assert_eq!(env_line("A=\"b c\""), Some(("A", "b c")));
        assert_eq!(env_line("A='b'"), Some(("A", "b")));
        assert_eq!(env_line("A=$B"), None);
        assert_eq!(env_line("A=\"$B\""), None);
        assert_eq!(env_line("A=b c"), None);
        assert_eq!(env_line("export A=b"), None);
        assert_eq!(env_line("A=\"b"), None);
        let tree = TempTree::new();
        tree.file(
            "/etc/environment",
            "XKB_DEFAULT_LAYOUT=fr\nXKB_DEFAULT_MODEL=pc104\n",
        );
        tree.file(
            "/h/.config/environment.d/10-a.conf",
            "XKB_DEFAULT_LAYOUT=de\n",
        );
        tree.file(
            "/h/.config/environment.d/20-b.conf",
            "XKB_DEFAULT_LAYOUT=ch\nXKB_DEFAULT_LAYOUT=cz\n",
        );
        tree.file(
            "/h/.config/environment.d/.30-c.conf",
            "XKB_DEFAULT_LAYOUT=it\n",
        );
        // Only `.conf` files are read.
        tree.file(
            "/h/.config/environment.d/40-d.txt",
            "XKB_DEFAULT_LAYOUT=pl\n",
        );
        let fs = RootFs::new(tree.root()).unwrap();
        let env = xkb_environment(&fs, Some("/h")).unwrap();
        assert_eq!(env["XKB_DEFAULT_LAYOUT"].value, "cz");
        assert_eq!(env["XKB_DEFAULT_LAYOUT"].line, 2);
        assert_eq!(env["XKB_DEFAULT_MODEL"].path, "/etc/environment");
        tree.file("/h/.config/regolith3/sway/env", "XKB_DEFAULT_LAYOUT='us'\n");
        let env = xkb_environment(&fs, Some("/h")).unwrap();
        assert_eq!(env["XKB_DEFAULT_LAYOUT"].value, "us");
        // A home without environment.d reads the system file alone.
        let env = xkb_environment(&fs, Some("/other")).unwrap();
        assert_eq!(env["XKB_DEFAULT_LAYOUT"].value, "fr");
        // Without a home, the system file alone too.
        assert_eq!(xkb_environment(&fs, None).unwrap(), env);
    }
}
