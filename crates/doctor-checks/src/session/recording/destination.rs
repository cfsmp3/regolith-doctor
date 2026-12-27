use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

use doctor_core::rootfs::{FileKind, FsError};
use doctor_core::session::{Account, join};
use doctor_core::{CheckError, Evidence, Finding, RootFs, Severity};

use super::{Recording, finding, note};
use crate::session::{
    at,
    capture_folders::{config_home, glib_value},
};

const KEY: &str = "XDG_VIDEOS_DIR";
const DEFAULT: &str = "$HOME/Videos";

fn assignment(line: &str) -> Option<&str> {
    let (key, raw) = line.split_once('=')?;
    if key.trim_matches([' ', '\t']) != KEY {
        return None;
    }
    let raw = raw.trim_matches([' ', '\t']);
    Some(
        raw.strip_prefix('"')
            .and_then(|value| value.strip_suffix('"'))
            .unwrap_or(raw),
    )
}

fn helper_folder(file: &str, home: &str) -> Option<(u32, String)> {
    let (line, value) = file
        .lines()
        .enumerate()
        .filter_map(|(line, text)| assignment(text).map(|value| (line as u32 + 1, value)))
        .last()?;
    if value == DEFAULT {
        return None;
    }
    let expanded = if value.is_empty() {
        join(home, "Videos")
    } else if let Some(tail) = ["$HOME", "${HOME}"].into_iter().find_map(|prefix| {
        value
            .strip_prefix(prefix)
            .filter(|tail| tail.is_empty() || tail.starts_with('/'))
    }) {
        format!("{home}{tail}")
    } else if value.starts_with('/') {
        value.to_owned()
    } else {
        join(home, value)
    };
    let folder = expanded
        .strip_suffix('/')
        .filter(|path| !path.is_empty())
        .unwrap_or(&expanded);
    Some((line, folder.to_owned()))
}

fn glib_folder(file: &str, home: &str) -> Option<String> {
    let raw = file.lines().rev().find_map(|line| glib_value(line, KEY))?;
    let raw = raw
        .strip_suffix('/')
        .filter(|raw| !raw.is_empty())
        .unwrap_or(raw);
    Some(
        raw.strip_prefix("$HOME")
            .map_or_else(|| raw.to_owned(), |tail| format!("{home}{tail}")),
    )
}

fn writable(user: &Account, owner: u32, group: u32, mode: u32) -> bool {
    let bit = if user.uid == owner {
        0o200
    } else if user.gids.contains(&group) {
        0o020
    } else {
        0o002
    };
    mode & bit != 0
}

/// Walk existing prefixes, using the nearest existing directory when the
/// remaining path must be created.
fn blocker(fs: &RootFs, folder: &str, user: &Account) -> Result<Option<PathBuf>, FsError> {
    let mut current = PathBuf::from("/");
    let mut shown = current.clone();
    let mut components = Path::new(folder).components();
    let (mut dir, mut uid, mut gid) = fs.stat_with_owner("/")?.expect("the root is a directory");
    for component in &mut components {
        match component {
            Component::Normal(part) => {
                current.push(part);
                shown.push(part);
            }
            Component::ParentDir => {
                current.pop();
                shown.push("..");
            }
            _ => continue,
        }
        let found = match fs.stat_with_owner(&current) {
            Ok(found) => found,
            Err(FsError::TooManyLinks(_)) => return Ok(Some(shown)),
            Err(FsError::Io { source, .. }) if source.kind() == ErrorKind::PermissionDenied => {
                return Ok(Some(shown));
            }
            Err(error) => return Err(error),
        };
        let Some((stat, owner, group)) = found else {
            if fs.is_link(&current)? {
                return Ok(Some(shown));
            }
            shown.pop();
            break;
        };
        if stat.kind != FileKind::Dir {
            return Ok(Some(shown));
        }
        if fs.is_link(&current)? {
            if let Some(target) = fs.canonical(&current)? {
                current = target;
            }
        }
        (dir, uid, gid) = (stat, owner, group);
    }
    Ok((!writable(user, uid, gid, dir.mode)).then_some(shown))
}

pub(super) fn run(recording: &Recording) -> Result<Vec<Finding>, CheckError> {
    let input = &recording.world.inputs;
    let fs = &input.fs;
    let Some(home) = input.home.as_deref() else {
        return Ok(Vec::new());
    };
    let Some((stat, uid, _)) = fs.stat_with_owner(home)? else {
        return Ok(Vec::new());
    };
    if stat.kind != FileKind::Dir {
        return Ok(Vec::new());
    }
    let mut user = None;
    let mut out = Vec::new();
    for model in &recording.world.models {
        let Some(config) = config_home(&model.env.window_manager, Some(home)) else {
            continue;
        };
        let path = join(&config, "user-dirs.dirs");
        let Ok(Some(bytes)) = fs.read_configured(&path) else {
            continue;
        };
        let file = String::from_utf8_lossy(&bytes);
        let Some((line, folder)) = helper_folder(&file, home) else {
            continue;
        };
        if user.is_none() {
            user = Some(Account::with_uid(fs, uid)?.unwrap_or(Account {
                uid,
                gids: Vec::new(),
            }));
        }
        let user = user.as_ref().expect("home owner was looked up");
        let glib = glib_folder(&file, home);
        let (kind, severity, message, outcome, guidance) = if let Some(blocking) =
            blocker(fs, &folder, user)?
        {
            (
                "unusable",
                Severity::Error,
                format!("The recording helper cannot create a new recording in {folder}."),
                Evidence::file(blocking.to_string_lossy()),
                "Choose a writable Videos directory or resolve the obstruction shown.",
            )
        } else if glib.as_deref() != Some(folder.as_str()) {
            let outcome = glib.map_or_else(
                || "GLib Videos is unset".into(),
                |path| format!("GLib Videos is {path}"),
            );
            (
                "elsewhere",
                Severity::Info,
                format!("Recordings land in {folder}, while {outcome}."),
                note(outcome),
                "Use a Videos assignment that the recording helper and GLib both interpret as the same directory.",
            )
        } else {
            continue;
        };
        out.push(finding(
            8,
            severity,
            &[model.spec.session],
            kind,
            message,
            [at(&path, Some(line)), Evidence::file(folder), outcome],
            guidance,
        ));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use doctor_core::testutil::TempTree;

    #[test]
    fn helper_uses_the_last_literal_assignment() {
        let home = "/srv/user";
        let earlier = " XDG_VIDEOS_DIR = \"$HOME/earlier\"\n";
        for (value, expected) in [
            ("\"${HOME}/Movies/\"", "/srv/user/Movies"),
            ("'$HOME/Vids'", "/srv/user/'$HOME/Vids'"),
            ("dir/$HOME/Vids", "/srv/user/dir/$HOME/Vids"),
            ("$HOMEetc", "/srv/user/$HOMEetc"),
            ("${HOME}", "/srv/user"),
            ("Movies", "/srv/user/Movies"),
            ("  ", "/srv/user/Videos"),
            ("/recordings//", "/recordings/"),
        ] {
            let input = format!("{earlier}XDG_VIDEOS_DIR={value}\nexport XDG_VIDEOS_DIR=/later\n");
            assert_eq!(
                helper_folder(&input, home),
                Some((2, expected.into())),
                "{value}"
            );
        }
        assert_eq!(helper_folder("XDG_VIDEOS_DIR=\"$HOME/Videos\"", home), None);
        assert_eq!(helper_folder("export XDG_VIDEOS_DIR=Movies", home), None);
    }

    #[test]
    fn glib_extracts_the_requested_key() {
        let pictures = " XDG_PICTURES_DIR = \"$HOME/Pictures/\"";
        let videos = " XDG_VIDEOS_DIR = \"/recordings/\" trailing";
        assert_eq!(
            glib_value(pictures, "XDG_PICTURES_DIR"),
            Some("$HOME/Pictures/")
        );
        assert_eq!(glib_value(pictures, KEY), None);
        assert_eq!(
            glib_folder(&format!("{videos}\nXDG_VIDEOS_DIR=ignored"), "/srv/user"),
            Some("/recordings".into())
        );
    }

    #[test]
    fn write_bits_use_the_home_owners_identity() {
        let tree = TempTree::new();
        tree.file(
            "/etc/passwd",
            "short:x:1000\nother:x:2000:2000::/srv/other:/bin/sh\nbad:x:1000:nan::/srv/bad:/bin/sh\nuser:x:1000:1001::/srv/user:/bin/sh\n",
        )
            .file(
                "/etc/group",
                "primary:x:1001:\nsecondary:x:1002:other,user\ninvalid:x:nan:user\n",
            );
        let fs = RootFs::new(tree.root()).unwrap();
        let user = Account::with_uid(&fs, 1000).unwrap().unwrap();
        assert_eq!(Account::named(&fs, "user").unwrap().as_ref(), Some(&user));
        assert_eq!(user.gids, [1001, 1002]);
        assert!(writable(&user, 1000, 2000, 0o200));
        assert!(!writable(&user, 1000, 1001, 0o022));
        assert!(writable(&user, 2000, 1001, 0o020));
        assert!(writable(&user, 2000, 1002, 0o020));
        assert!(!writable(&user, 2000, 1002, 0o002));
        assert!(writable(&user, 2000, 2000, 0o002));
        assert_eq!(Account::with_uid(&fs, 3000).unwrap(), None);
    }

    #[test]
    fn destination_walk_reports_the_first_obstruction() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};

        let tree = TempTree::new();
        tree.dir("/srv/user/readonly")
            .file("/srv/user/file", "")
            .link("/srv/user/dangling", "/missing")
            .link("/srv/user/loop", "loop");
        std::fs::set_permissions(
            tree.path("/srv/user/readonly"),
            std::fs::Permissions::from_mode(0o555),
        )
        .unwrap();
        let meta = tree.path("/srv/user").metadata().unwrap();
        let user = Account {
            uid: meta.uid(),
            gids: vec![meta.gid()],
        };
        let fs = RootFs::new(tree.root()).unwrap();
        for (folder, obstruction) in [
            ("/srv/user/file/Clips", "/srv/user/file"),
            ("/srv/user/dangling/Clips", "/srv/user/dangling"),
            ("/srv/user/loop/Clips", "/srv/user/loop"),
            ("/srv/user/readonly/new/Clips", "/srv/user/readonly"),
        ] {
            assert_eq!(
                blocker(&fs, folder, &user).unwrap(),
                Some(obstruction.into())
            );
        }
        assert_eq!(
            blocker(&fs, "/srv/user/readonly/../Clips", &user).unwrap(),
            None
        );
    }

    #[test]
    fn destination_walk_reports_a_denied_prefix_and_propagates_other_io_errors() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};

        let tree = TempTree::new();
        tree.dir("/closed/Clips");
        let closed = tree.path("/closed");
        let meta = closed.metadata().unwrap();
        let user = Account {
            uid: meta.uid(),
            gids: vec![meta.gid()],
        };
        let fs = RootFs::new(tree.root()).unwrap();
        std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o000)).unwrap();
        let expected = if closed.join("Clips").metadata().is_ok() {
            None
        } else {
            Some("/closed/Clips".into())
        };
        let result = blocker(&fs, "/closed/Clips", &user);
        std::fs::set_permissions(&closed, meta.permissions()).unwrap();
        assert_eq!(result.unwrap(), expected);
        assert!(matches!(
            blocker(&fs, "/bad\0name", &user),
            Err(FsError::Io { source, .. }) if source.kind() == ErrorKind::InvalidInput
        ));
    }
}
