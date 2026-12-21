//! The key catalogue: the resources the installed window manager
//! configuration reads with `set_from_resource`.
//!
//! For each session the readers come from the session's root
//! configuration selected by the launcher and from every regular file whose name
//! does not start with `.` in the four partial directories
//! (`/usr/share/regolith/common/config.d`,
//! `/usr/share/regolith/<session>/config.d`,
//! `~/.config/regolith3/common-wm/config.d`,
//! `~/.config/regolith3/<session>/config.d`). They are listed root
//! configuration first, then the directories in the order the root
//! configuration's `include` lines name them (directories it does not
//! name follow in the order above), files in byte order.

use std::collections::{BTreeMap, BTreeSet};

use super::session::HomeFiles;
use crate::finding::Session;
use crate::registry::Context;
use crate::rootfs::{FileKind, RootFs};
use crate::session::settings::{Layers, readable_file};

/// One `set_from_resource` line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reader {
    /// The file, as a path inside the root.
    pub path: String,
    /// Its line.
    pub line: u32,
    /// The variable it sets, such as `$mod`.
    pub variable: String,
    /// The resource it reads.
    pub key: String,
    /// The default exactly as written after the key, blanks at the edges
    /// removed and quotes kept.
    pub default: String,
}

fn session_dir(session: Session) -> &'static str {
    match session {
        Session::Sway => "sway",
        _ => "i3",
    }
}

/// The root configuration a session reads.
pub fn root_config(fs: &RootFs, home: Option<&HomeFiles>, session: Session) -> String {
    let mut cx = Context::new(fs.clone());
    cx.home = home.map(|home| home.home.clone().into());
    root_config_and_layers(&cx, session).0
}

/// Select the root and resolve the session's settings directories.
pub fn root_config_and_layers(cx: &Context, session: Session) -> (String, Layers) {
    let (layers, builtin) = Layers::for_context_with_layout(cx, session);
    let name = session_dir(session);
    let root = if builtin {
        layers
            .user_path(&format!("{name}/config"))
            .filter(|path| match session {
                Session::Sway => cx.fs.kind(path).ok() == Some(FileKind::File),
                _ => cx.fs.exists(path).unwrap_or(false),
            })
            .unwrap_or_else(|| format!("/etc/regolith/{name}/config"))
    } else {
        root_config_in(&cx.fs, &layers, session)
    };
    (root, layers)
}

/// Select the root using the layered settings directories.
pub fn root_config_in(fs: &RootFs, layers: &Layers, session: Session) -> String {
    let name = session_dir(session);
    layers
        .priority()
        .map(|(dir, _)| format!("{dir}/{name}/config"))
        .find(|path| readable_file(fs, path))
        .unwrap_or_else(|| format!("/etc/regolith/{name}/config"))
}

/// The catalogue of `session`: every reader, in order.
pub fn readers(fs: &RootFs, home: Option<&HomeFiles>, session: Session) -> Vec<Reader> {
    files(fs, home, session)
        .iter()
        .flat_map(|(path, text)| parse(path, text))
        .collect()
}

/// The variables the key combination of a `bindsym` or `bindcode` line
/// uses (`$mod+$ws1_key` uses `$mod` and `$ws1_key`), in the files the
/// catalogue reads. Such a variable holds a key or modifier name, whatever
/// its default looks like: `wm.workspace.01.key` defaults to `1`, the key.
pub fn binding_key_variables(
    fs: &RootFs,
    home: Option<&HomeFiles>,
    session: Session,
) -> BTreeSet<String> {
    let mut variables = BTreeSet::new();
    for (_, bytes) in files(fs, home, session) {
        let text = String::from_utf8_lossy(&bytes);
        for line in text.split('\n') {
            let mut words = line.split_whitespace();
            if !matches!(words.next(), Some("bindsym" | "bindcode")) {
                continue;
            }
            let Some(combo) = words.find(|w| !w.starts_with("--")) else {
                continue;
            };
            variables.extend(
                combo
                    .split('+')
                    .filter(|part| part.starts_with('$'))
                    .map(str::to_owned),
            );
        }
    }
    variables
}

/// For each variable, the directives whose line takes it as an argument
/// (`smart_gaps $wm.gaps.smart` gives `$wm.gaps.smart` → `smart_gaps`),
/// in the files the catalogue reads. Directives are lower case; `set` and
/// `set_from_resource` lines do not count.
pub fn directive_variables(
    fs: &RootFs,
    home: Option<&HomeFiles>,
    session: Session,
) -> BTreeMap<String, BTreeSet<String>> {
    let mut found: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (_, bytes) in files(fs, home, session) {
        let text = String::from_utf8_lossy(&bytes);
        for line in text.split('\n') {
            let mut words = line.split_whitespace();
            let Some(directive) = words.next().map(str::to_ascii_lowercase) else {
                continue;
            };
            if directive.starts_with('#') || directive.starts_with("set") {
                continue;
            }
            for word in words.filter(|w| w.starts_with('$')) {
                found
                    .entry(word.to_owned())
                    .or_default()
                    .insert(directive.clone());
            }
        }
    }
    found
}

/// The files of the catalogue, in order, with their contents.
fn files(fs: &RootFs, home: Option<&HomeFiles>, session: Session) -> Vec<(String, Vec<u8>)> {
    let name = session_dir(session);
    let root = root_config(fs, home, session);
    let root_text = fs.read(&root).ok().flatten().unwrap_or_default();
    let mut files = Vec::new();
    let mut dirs = vec![
        "/usr/share/regolith/common/config.d".to_owned(),
        format!("/usr/share/regolith/{name}/config.d"),
    ];
    if let Some(home) = home {
        let base = home.home.trim_end_matches('/');
        dirs.push(format!("{base}/.config/regolith3/common-wm/config.d"));
        dirs.push(format!("{base}/.config/regolith3/{name}/config.d"));
    }
    let included = include_order(&root_text, home);
    dirs.sort_by_key(|dir| included.iter().position(|i| i == dir).unwrap_or(usize::MAX));
    files.push((root, root_text));
    for dir in dirs {
        for file in fs.read_dir(&dir).unwrap_or_default() {
            if file.starts_with('.') {
                continue;
            }
            let path = format!("{dir}/{file}");
            if fs.kind(&path).ok() != Some(FileKind::File) {
                continue;
            }
            let text = fs.read(&path).ok().flatten().unwrap_or_default();
            files.push((path, text));
        }
    }
    files
}

/// The directories the `include` lines of a root configuration name, in
/// order, with `$HOME` and `~` expanded and the trailing `/*` removed.
fn include_order(text: &[u8], home: Option<&HomeFiles>) -> Vec<String> {
    let text = String::from_utf8_lossy(text);
    let mut dirs = Vec::new();
    for line in text.lines() {
        let mut words = line.split_whitespace();
        if words.next() != Some("include") {
            continue;
        }
        let Some(target) = words.next() else { continue };
        let target = match home {
            Some(home) => {
                let base = home.home.trim_end_matches('/');
                let expanded = target.replace("$HOME", base);
                match expanded.strip_prefix('~') {
                    Some(rest) if rest.is_empty() || rest.starts_with('/') => {
                        format!("{base}{rest}")
                    }
                    _ => expanded,
                }
            }
            None => target.to_owned(),
        };
        let dir = target
            .strip_suffix("/*")
            .unwrap_or(&target)
            .trim_end_matches('/');
        if !dirs.iter().any(|d| d == dir) {
            dirs.push(dir.to_owned());
        }
    }
    dirs
}

/// The `set_from_resource` lines of one file.
pub fn parse(path: &str, bytes: &[u8]) -> Vec<Reader> {
    let text = String::from_utf8_lossy(bytes);
    let mut readers = Vec::new();
    for (index, line) in text.split('\n').enumerate() {
        let line = line.strip_suffix('\r').unwrap_or(line);
        let Some(rest) = line.trim_start().strip_prefix("set_from_resource") else {
            continue;
        };
        if !rest.starts_with([' ', '\t']) {
            continue;
        }
        let rest = rest.trim_start();
        let Some((variable, rest)) = split_word(rest) else {
            continue;
        };
        let Some((key, rest)) = split_word(rest) else {
            continue;
        };
        readers.push(Reader {
            path: path.to_owned(),
            line: index as u32 + 1,
            variable: variable.to_owned(),
            key: key.to_owned(),
            default: rest.trim().to_owned(),
        });
    }
    readers
}

fn split_word(text: &str) -> Option<(&str, &str)> {
    let text = text.trim_start();
    if text.is_empty() {
        return None;
    }
    let end = text.find([' ', '\t']).unwrap_or(text.len());
    Some((&text[..end], &text[end..]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempTree;

    #[test]
    fn readers_follow_the_include_order() {
        let tree = TempTree::new();
        tree.file(
            "/etc/regolith/i3/config",
            "# set_from_resource <var> <key> <default>\nset_from_resource $mod  wm.mod Mod4\n\
             include $HOME/.config/regolith3/i3/config.d/*\ninclude /usr/share/regolith/i3/config.d/*\n",
        );
        tree.file(
            "/usr/share/regolith/i3/config.d/40_style",
            "  set_from_resource $c wm.client.focused.color.border \"#002b36\"  \n",
        );
        tree.file(
            "/usr/share/regolith/i3/config.d/.hidden",
            "set_from_resource $h wm.hidden x\n",
        );
        tree.file(
            "/usr/share/regolith/common/config.d/10_x",
            "set_from_resource $x wm.x\n",
        );
        tree.file(
            "/home/user/.config/regolith3/i3/config.d/99_mine",
            "set_from_resource $m wm.mine 1\n",
        );
        let fs = RootFs::new(tree.root()).unwrap();
        let home = HomeFiles::new("/home/user");
        let found: Vec<(String, String)> = readers(&fs, Some(&home), Session::I3)
            .into_iter()
            .map(|r| (r.key, r.default))
            .collect();
        assert_eq!(
            found,
            [
                ("wm.mod".into(), "Mod4".into()),
                ("wm.mine".into(), "1".into()),
                (
                    "wm.client.focused.color.border".into(),
                    "\"#002b36\"".into()
                ),
                ("wm.x".into(), String::new()),
            ]
        );
        assert_eq!(
            root_config(&fs, Some(&home), Session::Sway),
            "/etc/regolith/sway/config"
        );
    }

    #[test]
    fn binding_keys_name_their_variables() {
        let tree = TempTree::new();
        tree.file(
            "/etc/regolith/sway/config",
            "bindsym $mod+$ws1_key workspace number $ws1\n\
             bindsym --to-code --no-warn $mod+Shift+$ws2_key move container to workspace $ws2\n\
             bindcode $alt+49 exec $term\n  bindsym x exec $other\nbindsym --release\n",
        );
        tree.file(
            "/home/user/.config/regolith3/sway/config.d/50_mine",
            "bindsym $mod+$mine nop\n# bindsym $mod+$commented nop\n",
        );
        let fs = RootFs::new(tree.root()).unwrap();
        let home = HomeFiles::new("/home/user");
        let found = binding_key_variables(&fs, Some(&home), Session::Sway);
        let found: Vec<&str> = found.iter().map(String::as_str).collect();
        assert_eq!(found, ["$alt", "$mine", "$mod", "$ws1_key", "$ws2_key"]);
    }

    fn found(fs: &RootFs, home: Option<&HomeFiles>) -> Vec<(String, String, String)> {
        readers(fs, home, Session::I3)
            .into_iter()
            .map(|r| (r.path, r.key, r.default))
            .collect()
    }

    #[test]
    fn a_users_root_configuration_tildes_and_lines_that_set_nothing() {
        let tree = TempTree::new();
        tree.file(
            "/home/user/.config/regolith3/i3/config",
            "set_from_resource $a wm.a 1\ninclude ~/.config/regolith3/common-wm/config.d/*\n\
             include ~/.config/regolith3/common-wm/config.d/*\ninclude ~\ninclude ~other/x\ninclude\n",
        );
        tree.file(
            "/home/user/.config/regolith3/common-wm/config.d/10_c",
            "set_from_resourcex $x wm.x\nset_from_resource \nset_from_resource $v\nset_from_resource\t$c wm.c 2\n",
        );
        tree.dir("/home/user/.config/regolith3/common-wm/config.d/20_dir");
        tree.file(
            "/usr/share/regolith/common/config.d/30_s",
            "set_from_resource $s wm.s 3\n",
        );
        let fs = RootFs::new(tree.root()).unwrap();
        let home = HomeFiles::new("/home/user");
        assert_eq!(
            found(&fs, Some(&home)),
            [
                (
                    "/home/user/.config/regolith3/i3/config".into(),
                    "wm.a".into(),
                    "1".into()
                ),
                (
                    "/home/user/.config/regolith3/common-wm/config.d/10_c".into(),
                    "wm.c".into(),
                    "2".into()
                ),
                (
                    "/usr/share/regolith/common/config.d/30_s".into(),
                    "wm.s".into(),
                    "3".into()
                ),
            ]
        );
        assert_eq!(
            include_order(
                b"include ~\ninclude ~/a/*\ninclude ~other/x\ninclude ~/a\n",
                Some(&home)
            ),
            ["/home/user", "/home/user/a", "~other/x"]
        );
    }

    #[test]
    fn without_a_home_the_system_root_and_directories_are_read() {
        let tree = TempTree::new();
        tree.file(
            "/etc/regolith/i3/config",
            "set_from_resource $r wm.r 0\ninclude $HOME/.config/regolith3/i3/config.d/*\ninclude /usr/share/regolith/i3/config.d/*\n",
        );
        tree.file(
            "/usr/share/regolith/i3/config.d/10_i",
            "set_from_resource $i wm.i 1\n",
        );
        tree.file(
            "/usr/share/regolith/common/config.d/10_c",
            "set_from_resource $c wm.c 2\n",
        );
        let fs = RootFs::new(tree.root()).unwrap();
        assert_eq!(
            found(&fs, None),
            [
                ("/etc/regolith/i3/config".into(), "wm.r".into(), "0".into()),
                (
                    "/usr/share/regolith/i3/config.d/10_i".into(),
                    "wm.i".into(),
                    "1".into()
                ),
                (
                    "/usr/share/regolith/common/config.d/10_c".into(),
                    "wm.c".into(),
                    "2".into()
                ),
            ]
        );
        assert_eq!(include_order(b"include $HOME/x/*\n", None), ["$HOME/x"]);
    }
}
