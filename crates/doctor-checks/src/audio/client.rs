//! The PulseAudio client settings visible in one launch environment.

use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};

use doctor_core::session::env::Vars;
use doctor_core::session::join;
use doctor_core::{FileKind, RootFs};

const DEFAULT_FILE: &str = "/etc/pulse/client.conf";
const CLIENT_KEYS: [&str; 14] = [
    "daemon-binary",
    "extra-arguments",
    "default-sink",
    "default-source",
    "default-server",
    "default-dbus-server",
    "autospawn",
    "cookie-file",
    "disable-shm",
    "enable-shm",
    "enable-memfd",
    "shm-size-bytes",
    "auto-connect-localhost",
    "auto-connect-display",
];

#[derive(Debug, Clone)]
pub(super) struct Assignment {
    pub path: String,
    pub line: u32,
    pub name: &'static str,
    pub value: String,
}

pub(super) fn assignment(fs: &RootFs, home: Option<&str>, vars: &Vars) -> Option<Assignment> {
    if let Some(var) = vars.get("PULSE_SERVER") {
        let (path, line) = var.last()?.at()?;
        return Some(Assignment {
            path: path.to_owned(),
            line,
            name: "PULSE_SERVER",
            value: var.value.text()?.to_owned(),
        });
    }
    let main = if let Some(config) = vars.get("PULSE_CLIENTCONFIG") {
        in_root(home, config.value.text()?)?
    } else {
        let custom = match vars.get("PULSE_CONFIG_PATH") {
            Some(dir) => in_root(home, dir.value.text()?).map(|p| join(&p, "client.conf")),
            None => None,
        };
        custom
            .into_iter()
            .chain(home.map(|h| join(h, ".pulse/client.conf")))
            .chain(home.map(|h| join(h, ".config/pulse/client.conf")))
            .chain([DEFAULT_FILE.to_owned()])
            .find(|p| !matches!(fs.kind(p), Ok(FileKind::Missing)))?
    };
    file_assignment(fs, &main)
}

fn file_assignment(fs: &RootFs, main: &str) -> Option<Assignment> {
    let mut deciding = None;
    let mut active = BTreeSet::new();
    if matches!(
        read_file(fs, main, &mut deciding, &mut active),
        Parse::Unavailable | Parse::Missing
    ) {
        return None;
    }
    let drop_ins = format!("{main}.d");
    let mut names = fs.read_dir(&drop_ins).unwrap_or_default();
    names.sort_unstable();
    for name in names.iter().filter(|name| name.ends_with(".conf")) {
        read_file(fs, &join(&drop_ins, name), &mut deciding, &mut active);
    }
    deciding
}

#[derive(PartialEq, Eq)]
enum Parse {
    Complete,
    Missing,
    Unavailable,
    Stopped,
}

fn read_file(
    fs: &RootFs,
    path: &str,
    deciding: &mut Option<Assignment>,
    active: &mut BTreeSet<PathBuf>,
) -> Parse {
    let canonical = match fs.canonical(path) {
        Ok(Some(path)) => path,
        Ok(None) => return Parse::Missing,
        Err(_) => return Parse::Unavailable,
    };
    // Cycles cannot supply any more assignments. Bound nesting for damaged
    // configurations even when every include is a distinct file.
    if active.len() >= 64 || active.contains(&canonical) {
        return Parse::Stopped;
    }
    match fs.stat(&canonical) {
        Ok(Some(stat)) if stat.kind == FileKind::File && stat.mode & 0o444 != 0 => {}
        _ => return Parse::Unavailable,
    }
    let Ok(Some(bytes)) = fs.read(&canonical) else {
        return Parse::Unavailable;
    };
    active.insert(canonical.clone());
    let result = parse_lines(fs, path, &String::from_utf8_lossy(&bytes), deciding, active);
    active.remove(&canonical);
    result
}

fn parse_lines(
    fs: &RootFs,
    path: &str,
    text: &str,
    deciding: &mut Option<Assignment>,
    active: &mut BTreeSet<PathBuf>,
) -> Parse {
    for (index, line) in text.lines().enumerate() {
        let line = line.split([';', '#']).next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if let Some(target) = line
            .strip_prefix(".include")
            .filter(|s| s.starts_with(char::is_whitespace))
        {
            let parent = Path::new(path).parent().and_then(Path::to_str);
            let Some(target) = in_root(parent, target.trim()) else {
                return Parse::Stopped;
            };
            if !matches!(
                read_file(fs, &target, deciding, active),
                Parse::Complete | Parse::Missing
            ) {
                return Parse::Stopped;
            }
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            return Parse::Stopped;
        };
        let key = key.trim();
        if !CLIENT_KEYS.contains(&key) {
            return Parse::Stopped;
        }
        if key == "default-server" {
            *deciding = Some(Assignment {
                path: path.to_owned(),
                line: index as u32 + 1,
                name: "default-server",
                value: value.trim().to_owned(),
            });
        }
    }
    Parse::Complete
}

fn in_root(base: Option<&str>, path: &str) -> Option<String> {
    if path.is_empty() {
        return None;
    }
    let path = if path.starts_with('/') {
        PathBuf::from(path)
    } else {
        Path::new(base?).join(path)
    };
    let mut absolute = PathBuf::from("/");
    for component in path.components() {
        match component {
            Component::Normal(name) => absolute.push(name),
            Component::ParentDir if !absolute.pop() => return None,
            _ => {}
        }
    }
    absolute.into_os_string().into_string().ok()
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Route {
    Local,
    Remote,
    Unreachable,
}

pub(super) fn route(value: &str, machine: Option<&str>, listening: &[String]) -> Route {
    let mut remote = false;
    for item in value.split_whitespace() {
        let item = if let Some(prefixed) = item.strip_prefix('{') {
            let Some((id, suffix)) = prefixed.split_once('}') else {
                continue;
            };
            if suffix.is_empty() || Some(id) != machine {
                continue;
            }
            suffix
        } else {
            item
        };
        let path = item.strip_prefix("unix:").unwrap_or(item);
        if path.starts_with('/') && listening.iter().any(|p| p == path) {
            return Route::Local;
        }
        if !item.starts_with("unix:") && remote_address(item) {
            remote = true;
        }
    }
    if remote {
        Route::Remote
    } else {
        Route::Unreachable
    }
}

fn remote_address(item: &str) -> bool {
    if let Some(address) = ["tcp:", "tcp4:", "tcp6:"]
        .into_iter()
        .find_map(|prefix| item.strip_prefix(prefix))
    {
        return !address.is_empty();
    }
    if let Some((host, port)) = item.strip_prefix('[').and_then(|s| s.split_once("]:")) {
        return !host.is_empty() && port.parse::<u16>().is_ok();
    }
    let host = match item.split_once(':') {
        Some((host, port)) if port.parse::<u16>().is_ok() => host,
        Some(_) => return false,
        None => item,
    };
    !host.is_empty()
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}

#[cfg(test)]
mod tests {
    use super::*;
    use doctor_core::testutil::TempTree;

    const MAIN: &str = "/etc/pulse/client.conf";

    #[test]
    fn an_unknown_main_key_preserves_the_prefix_and_allows_drop_ins() {
        let tree = TempTree::new();
        tree.file(MAIN, "autospawn = no\ndefault-server = first # comment\nunknown = yes\ndefault-server = ignored\n");
        let fs = RootFs::new(tree.root()).unwrap();
        let find = || file_assignment(&fs, MAIN).unwrap();
        assert_eq!((find().value.as_str(), find().line), ("first", 2));
        tree.file(
            "/etc/pulse/client.conf.d/10-next.conf",
            "default-server = second; comment\n",
        );
        assert_eq!(find().value, "second");
    }

    #[test]
    fn an_unknown_drop_in_key_stops_only_its_own_file() {
        let tree = TempTree::new();
        tree.file(MAIN, "default-server = first\n")
            .file(
                "/etc/pulse/client.conf.d/10-dead.conf",
                "default-server = second\nunknown = yes\ndefault-server = ignored\n",
            )
            .link("/etc/pulse/client.conf.d/30-missing.conf", "/missing");
        let fs = RootFs::new(tree.root()).unwrap();
        let find = || file_assignment(&fs, MAIN).unwrap();
        assert_eq!(find().value, "second");
        tree.file(
            "/etc/pulse/client.conf.d/20-next.conf",
            "default-server = third\n",
        );
        assert_eq!(find().value, "third");
    }

    #[test]
    fn a_bad_key_in_an_include_stops_the_parent_but_keeps_the_included_prefix() {
        let tree = TempTree::new();
        tree.file(
            MAIN,
            "default-server = first\n.include child.conf\ndefault-server = ignored\n",
        )
        .file(
            "/etc/pulse/child.conf",
            "default-server = child\nunknown = yes\ndefault-server = ignored\n",
        );
        let fs = RootFs::new(tree.root()).unwrap();
        let found = file_assignment(&fs, MAIN).unwrap();
        assert_eq!(
            (found.path.as_str(), found.value.as_str(), found.line),
            ("/etc/pulse/child.conf", "child", 1)
        );
    }

    #[test]
    fn a_missing_include_is_skipped_and_an_unreadable_one_stops_the_parent() {
        let tree = TempTree::new();
        tree.file(
            MAIN,
            "default-server = first\n.include child.conf\ndefault-server = last\n",
        );
        let fs = RootFs::new(tree.root()).unwrap();
        let find = || file_assignment(&fs, MAIN).unwrap();
        assert_eq!(find().value, "last");
        tree.file("/etc/pulse/child.conf/in-a-directory", "");
        assert_eq!(find().value, "first");
    }

    #[test]
    fn entries_match_local_paths_and_apply_machine_id_before_the_transport() {
        let listening = ["/run/user/42/pulse/native".to_owned()];
        for local in [
            "/run/user/42/pulse/native",
            "unix:/run/user/42/pulse/native",
            "{id}unix:/run/user/42/pulse/native",
            "{other} unix:/run/user/42/pulse/native",
            "remote:42 unix:/run/user/42/pulse/native",
        ] {
            assert_eq!(
                route(local, Some("id"), &listening),
                Route::Local,
                "{local}"
            );
        }
        for remote in [
            "tcp:box",
            "tcp4:box",
            "tcp6:[::1]",
            "box",
            "box:4713",
            "[::1]:4713",
        ] {
            assert_eq!(
                route(remote, Some("id"), &listening),
                Route::Remote,
                "{remote}"
            );
        }
        for dead in [
            "unix:native",
            "unix:/bad",
            "relative/native",
            "{other}box",
            "{other}unix:/run/user/42/pulse/native",
            "{id}",
            "{other}",
        ] {
            assert_eq!(
                route(dead, Some("id"), &listening),
                Route::Unreachable,
                "{dead}"
            );
        }
        assert_eq!(route("{id}box", None, &listening), Route::Unreachable);
        assert_eq!(
            route("unix:/run/user/42/pulse/native", Some("id"), &[]),
            Route::Unreachable
        );
    }

    #[test]
    fn malformed_include_paths_and_cycles_keep_the_last_valid_assignment() {
        let tree = TempTree::new();
        let fs = RootFs::new(tree.root()).unwrap();
        for invalid in [
            ".include client.conf",
            ".include /../../outside",
            "default-server",
        ] {
            tree.file(
                MAIN,
                format!("default-server = before\n{invalid}\ndefault-server = after\n"),
            );
            let found = file_assignment(&fs, MAIN).unwrap();
            assert_eq!(
                (found.value.as_str(), found.line),
                ("before", 1),
                "{invalid}"
            );
        }
        tree.link("/etc/pulse/loop.conf", "loop.conf");
        assert!(file_assignment(&fs, "/etc/pulse/loop.conf").is_none());
        assert!(file_assignment(&fs, "/etc/pulse/absent.conf").is_none());
        assert!(in_root(Some("/home/user"), "").is_none());
        assert_eq!(
            route("{mismatched box:wrong", Some("id"), &[]),
            Route::Unreachable
        );
    }
}
