use doctor_core::rootfs::{FileKind, RootFs};
use doctor_core::session::{SessionModel, env::Vars, join, portal::older_than};
use doctor_core::{CheckError, Evidence, Finding, FixClass, Session, Severity};

use super::capture::has_implicit_save;
use super::{CaptureFolders, World, at, finding};

const DIRS: &str = "user-dirs.dirs";
const PICTURES: &str = "XDG_PICTURES_DIR";
const SCREENSHOTS: &str = "XDG_SCREENSHOTS_DIR";

#[derive(Debug, PartialEq, Eq)]
struct Folder {
    path: String,
    source: Evidence,
}

impl Folder {
    fn home(home: &str) -> Self {
        Self {
            path: home.into(),
            source: Evidence::file(home),
        }
    }
}

pub(super) fn config_home(vars: &Vars, home: Option<&str>) -> Option<String> {
    if let Some(config) = vars.get("XDG_CONFIG_HOME") {
        let path = config.value.text()?;
        if !path.is_empty() {
            return path.starts_with('/').then(|| path.to_owned());
        }
    }
    home.map(|home| join(home, ".config"))
}

fn legacy_unsafe(path: &str) -> bool {
    path.contains([' ', '\t', '*', '?', '['])
}

enum Assignment {
    Value(Folder),
    Unknown,
}

fn shell_value(raw: &str, home: &str) -> Option<String> {
    let (quoted, mut raw) = match raw.chars().next() {
        Some(q @ ('\'' | '"')) => {
            let rest = &raw[1..];
            let close = rest.rfind(q)?;
            let after = rest[close + 1..].trim_start_matches([' ', '\t']);
            if !after.is_empty() && !after.starts_with('#') {
                return None;
            }
            let inner = &rest[..close];
            if q == '\'' {
                return Some(inner.to_owned());
            }
            (true, inner)
        }
        _ => (false, raw.split([' ', '\t']).next().unwrap_or_default()),
    };
    let mut value = String::new();
    while let Some(c) = raw.chars().next() {
        raw = &raw[c.len_utf8()..];
        match c {
            '$' => {
                let tail = raw.strip_prefix("{HOME}").or_else(|| {
                    let tail = raw.strip_prefix("HOME")?;
                    (!tail.starts_with(|c: char| c == '_' || c.is_ascii_alphanumeric()))
                        .then_some(tail)
                })?;
                value.push_str(home);
                raw = tail;
            }
            '\x60' => return None,
            '~' if !quoted && value.is_empty() => return None,
            _ => value.push(c),
        }
    }
    Some(value)
}

fn shell_assignment(line: &str) -> Option<(&str, &str)> {
    let text = line.trim_start_matches([' ', '\t']);
    let text = text
        .strip_prefix("export")
        .filter(|s| s.starts_with([' ', '\t']))
        .map_or(text, |s| s.trim_start_matches([' ', '\t']));
    let (name, raw) = text.split_once('=')?;
    if !matches!(name, PICTURES | SCREENSHOTS) || raw.starts_with([' ', '\t']) {
        return None;
    }
    Some((name, raw))
}

fn sway_folder(
    world: &World,
    model: &SessionModel,
    home: &str,
) -> Result<Option<Folder>, CheckError> {
    let fs = &world.inputs.fs;
    let Some(version) = world.inputs.installed.get("grimshot") else {
        return Ok(None);
    };
    if !has_implicit_save(world, model)? {
        return Ok(None);
    }
    let vars = &model.env.window_manager;
    let old = older_than(world.inputs.system, version, "1.8");
    let file_wins = older_than(world.inputs.system, version, "1.12");
    let filename_format = vars.get("GRIMSHOT_FILENAME_FORMAT");
    if !older_than(world.inputs.system, version, "1.11")
        && filename_format.is_some_and(|var| var.value.text() != Some(""))
    {
        return Ok(None);
    }
    let Some(config) = config_home(vars, Some(home)) else {
        return Ok(None);
    };
    let file = join(&config, DIRS);
    if old && legacy_unsafe(&file) {
        return Ok(None);
    }
    let mut from_file = std::collections::BTreeMap::new();
    if let Some(text) = fs.read_to_string(&file)? {
        for (line, text) in text.lines().enumerate() {
            if let Some((name, raw)) = shell_assignment(text) {
                let value = shell_value(raw, home).map_or(Assignment::Unknown, |path| {
                    Assignment::Value(Folder {
                        path,
                        source: at(&file, Some(line as u32 + 1)),
                    })
                });
                from_file.insert(name.to_owned(), value);
            }
        }
    }
    for name in [SCREENSHOTS, PICTURES] {
        let env = vars.get(name).map(|var| {
            var.value.text().map_or(Assignment::Unknown, |value| {
                Assignment::Value(Folder {
                    path: value.to_owned(),
                    source: var
                        .last()
                        .and_then(|origin| origin.path.as_deref().map(|p| at(p, origin.line)))
                        .unwrap_or_else(|| Evidence::file(home)),
                })
            })
        });
        let file = from_file.remove(name);
        let chosen = if file_wins {
            file.or(env)
        } else {
            env.filter(|a| !matches!(a, Assignment::Value(v) if v.path.is_empty()))
                .or(file)
        };
        match chosen {
            Some(Assignment::Unknown) => return Ok(None),
            Some(Assignment::Value(folder)) if !folder.path.is_empty() => {
                return Ok(valid_sway(folder, old));
            }
            _ => {}
        }
    }
    Ok(valid_sway(Folder::home(home), old))
}

fn valid_sway(folder: Folder, old: bool) -> Option<Folder> {
    if !folder.path.starts_with('/')
        || folder.path.contains('\\')
        || folder.path.bytes().any(|b| b.is_ascii_control())
        || old && legacy_unsafe(&folder.path)
    {
        return None;
    }
    Some(folder)
}

pub(super) fn glib_value<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let tail = line.trim_start_matches([' ', '\t']).strip_prefix(key)?;
    let tail = tail.trim_start_matches([' ', '\t']).strip_prefix('=')?;
    let raw = tail.trim_start_matches([' ', '\t']).strip_prefix('"')?;
    let (value, _) = raw.rsplit_once('"')?;
    (value.starts_with("$HOME") || value.starts_with('/')).then_some(value)
}

fn i3_folder(
    world: &World,
    model: &SessionModel,
    home: &str,
) -> Result<Option<Folder>, CheckError> {
    let fs = &world.inputs.fs;
    let Some(config) = config_home(&model.env.session, Some(home)) else {
        return Ok(None);
    };
    let file = join(&config, DIRS);
    let mut folder = Folder::home(home);
    if let Some(text) = fs.read_to_string(&file)? {
        for (line, text) in text.lines().enumerate() {
            let Some(raw) = glib_value(text, PICTURES) else {
                continue;
            };
            if raw == "/"
                || raw.ends_with("//")
                || raw
                    .strip_prefix("$HOME")
                    .is_some_and(|tail| !tail.is_empty() && !tail.starts_with('/'))
            {
                return Ok(None);
            }
            let raw = raw.strip_suffix('/').unwrap_or(raw);
            let path = raw
                .strip_prefix("$HOME")
                .map_or_else(|| raw.to_owned(), |tail| format!("{home}{tail}"));
            folder = Folder {
                path,
                source: at(&file, Some(line as u32 + 1)),
            };
        }
    }
    if kind(fs, &folder.path)? == FileKind::Missing {
        folder = Folder::home(home);
    }
    Ok(Some(folder))
}

fn kind(fs: &RootFs, path: &str) -> Result<FileKind, CheckError> {
    Ok(match fs.canonical(path)? {
        Some(path) => fs.kind(path)?,
        None => FileKind::Missing,
    })
}

pub(super) fn run(world: &World) -> Result<Vec<Finding>, CheckError> {
    let Some(home) = world.inputs.home.as_deref() else {
        return Ok(Vec::new());
    };
    let mut findings = Vec::new();
    let mut sway = None;
    let mut i3 = None;
    for model in &world.models {
        let session = model.spec.session;
        let folder = match session {
            Session::I3 => i3_folder(world, model, home)?,
            Session::Sway => sway_folder(world, model, home)?,
            Session::Gnome => None,
        };
        let Some(folder) = folder else { continue };
        if kind(&world.inputs.fs, &folder.path)? != FileKind::Dir {
            let fix = format!(
                "Make {} a directory or change the destination set by {}.",
                folder.path,
                folder.source.path.as_deref().unwrap_or(home)
            );
            findings.push(finding(
                CaptureFolders::ID,
                Severity::Error,
                &[session],
                format!(
                    "The {session} screenshot destination {} is not a directory",
                    folder.path
                ),
                vec![folder.source],
                FixClass::ReportOnly,
                fix,
            ));
        } else if session == Session::Sway {
            sway = Some(folder);
        } else {
            i3 = Some(folder);
        }
    }
    if let (Some(sway), Some(i3)) = (sway, i3) {
        if sway.path.trim_end_matches('/') != i3.path.trim_end_matches('/') {
            findings.push(finding(
                CaptureFolders::ID,
                Severity::Info,
                &[Session::I3, Session::Sway],
                format!(
                    "sway saves screenshots to {}, while i3 saves them to {}",
                    sway.path, i3.path
                ),
                vec![sway.source, i3.source],
                FixClass::ReportOnly,
                "Set the same destination for both sessions if you want screenshots together.",
            ));
        }
    }
    Ok(findings)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::fixture::{HOME, context, package, regolith, run as findings};

    #[test]
    fn shell_assignments_respect_quoting_and_home_boundaries() {
        assert_eq!(
            shell_assignment(r#" export XDG_PICTURES_DIR="${HOME}/Shots""#),
            Some((PICTURES, r#""${HOME}/Shots""#))
        );
        assert_eq!(shell_assignment("XDG_PICTURES_DIR =/srv/shots"), None);
        assert_eq!(
            shell_value(r#""${HOME}/two spaces" # comment"#, "/srv/user").as_deref(),
            Some("/srv/user/two spaces")
        );
        assert_eq!(
            shell_value("'$HOME/Shots'", "/srv/user").as_deref(),
            Some("$HOME/Shots")
        );
        assert_eq!(shell_value("$HOMELESS/Shots", "/srv/user"), None);
        assert_eq!(shell_value(r#""/srv/shots" unexpected"#, "/srv/user"), None);
        assert_eq!(shell_value("~/shots", "/srv/user"), None);
        assert_eq!(shell_value("\x60pwd\x60/shots", "/srv/user"), None);
    }

    #[test]
    fn screenshot_destinations_follow_session_precedence_and_keep_evidence() {
        let dirs = format!("{HOME}/.config/user-dirs.dirs");
        let tree = regolith(&package("grimshot", "1.12"));
        tree.script("/usr/bin/grimshot", "exit 0");
        tree.file(
            &format!("{HOME}/.config/regolith3/sway/config"),
            "bindsym Print exec grimshot save screen\n",
        )
        .file(
            "/etc/environment",
            "PATH=/usr/bin\nXDG_SCREENSHOTS_DIR=/env-shots\n",
        )
        .file(
            &dirs,
            "XDG_SCREENSHOTS_DIR=/file-shots\nXDG_PICTURES_DIR=\"$HOME/Pictures/\"\n",
        )
        .dir("/env-shots")
        .dir("/file-shots")
        .dir(&format!("{HOME}/Pictures"));

        let result = findings(&CaptureFolders, &tree);
        assert_eq!(result.len(), 1, "{result:?}");
        assert_eq!(result[0].severity, Severity::Info);
        assert!(result[0].message.contains("/env-shots"));
        assert!(result[0].message.contains(&format!("{HOME}/Pictures")));
        assert_eq!(
            result[0].evidence[0].path.as_deref(),
            Some("/etc/environment")
        );
        assert_eq!(result[0].evidence[1].path.as_deref(), Some(dirs.as_str()));

        tree.file(
            "/var/lib/dpkg/status",
            format!(
                "{}{}{}",
                package("regolith-session-flashback", "1"),
                package("regolith-session-sway", "1"),
                package("grimshot", "1.10"),
            ),
        );
        let result = findings(&CaptureFolders, &tree);
        assert_eq!(result.len(), 1, "{result:?}");
        assert!(result[0].message.contains("/file-shots"));

        tree.file(
            &dirs,
            "XDG_SCREENSHOTS_DIR=/missing\nXDG_PICTURES_DIR=\"/also-missing\"\n",
        );
        let result = findings(&CaptureFolders, &tree);
        assert_eq!(result.len(), 1, "{result:?}");
        assert_eq!(result[0].severity, Severity::Error);
        assert!(result[0].message.contains("/missing"));

        tree.file(
            &dirs,
            "XDG_SCREENSHOTS_DIR=$OTHER/Shots\nXDG_PICTURES_DIR=\"/\"\n",
        );
        assert!(findings(&CaptureFolders, &tree).is_empty());
    }

    #[test]
    fn custom_filename_format_suppresses_sway_destination_inference() {
        let tree = regolith(&package("grimshot", "1.11"));
        tree.script("/usr/bin/grimshot", "exit 0");
        tree.file(
            &format!("{HOME}/.config/regolith3/sway/config"),
            "bindsym Print exec grimshot save screen\n",
        )
        .file(
            "/etc/environment",
            "PATH=/usr/bin\nGRIMSHOT_FILENAME_FORMAT=%Y\nXDG_PICTURES_DIR=/missing\n",
        );
        let world = World::read(&context(&tree)).unwrap();
        let model = world
            .models
            .iter()
            .find(|m| m.spec.session == Session::Sway)
            .unwrap();
        assert!(has_implicit_save(&world, model).unwrap());
        assert_eq!(sway_folder(&world, model, HOME).unwrap(), None);
    }

    #[test]
    fn older_grimshot_rejects_shell_sensitive_destinations() {
        for (path, old, expected) in [
            ("/two spaces", true, false),
            ("/two spaces", false, true),
            ("/[glob]", true, false),
            ("relative", false, false),
            ("/back\\slash", false, false),
            ("/control\ncharacter", false, false),
        ] {
            assert_eq!(
                valid_sway(Folder::home(path), old).is_some(),
                expected,
                "{path:?}"
            );
        }
    }

    #[test]
    fn sway_falls_back_to_home_when_no_destination_is_configured() {
        let tree = regolith(&package("grimshot", "1.12"));
        tree.script("/usr/bin/grimshot", "exit 0");
        tree.file(
            &format!("{HOME}/.config/regolith3/sway/config"),
            "bindsym Print exec grimshot save screen\n",
        )
        .file("/etc/environment", "PATH=/usr/bin\n");
        let world = World::read(&context(&tree)).unwrap();
        let model = world
            .models
            .iter()
            .find(|m| m.spec.session == Session::Sway)
            .unwrap();
        assert_eq!(
            sway_folder(&world, model, HOME).unwrap(),
            Some(Folder::home(HOME))
        );
    }

    #[test]
    fn config_home_requires_an_absolute_known_value() {
        use doctor_core::session::env::{Value, Var};

        for (value, expected) in [
            (
                Value::Set("/custom-config".into()),
                Some("/custom-config".into()),
            ),
            (Value::Set("relative".into()), None),
            (Value::Set(String::new()), Some(format!("{HOME}/.config"))),
            (Value::Unknown, None),
        ] {
            let vars = Vars::from([(
                "XDG_CONFIG_HOME".into(),
                Var {
                    value,
                    origin: vec![],
                },
            )]);
            assert_eq!(config_home(&vars, Some(HOME)), expected);
        }
    }

    #[test]
    fn sway_uses_the_default_filename_when_the_format_is_empty() {
        let tree = regolith(&package("grimshot", "1.12"));
        let dirs = "/home/user/.config/user-dirs.dirs";
        tree.script("/usr/bin/grimshot", "exit 0");
        tree.file(
            "/home/user/.config/regolith3/sway/config",
            "bindsym Print exec grimshot save screen\n",
        )
        .file(
            "/etc/environment",
            "PATH=/usr/bin\nGRIMSHOT_FILENAME_FORMAT=\n",
        )
        .file(dirs, "XDG_SCREENSHOTS_DIR=${HOME}/missing\n");
        let result = findings(&CaptureFolders, &tree);
        assert_eq!(result.len(), 1, "{result:?}");
        assert_eq!(result[0].sessions, [Session::Sway]);
        assert_eq!(result[0].severity, Severity::Error);
        assert_eq!(result[0].evidence, [at(dirs, Some(1))]);
        assert!(result[0].message.contains("/home/user/missing"));

        tree.file(
            "/etc/security/pam_env.conf",
            "XDG_SCREENSHOTS_DIR DEFAULT=${OTHER}/shots\n",
        );
        assert!(findings(&CaptureFolders, &tree).is_empty());
    }

    #[test]
    fn i3_pictures_paths_distinguish_fallback_from_an_invalid_setting() {
        let tree = regolith(&package("grimshot", "1.12"));
        let dirs = "/home/user/.config/user-dirs.dirs";
        tree.script("/usr/bin/grimshot", "exit 0");
        tree.file(
            "/home/user/.config/regolith3/sway/config",
            "bindsym Print exec grimshot save screen\n",
        )
        .file(
            "/etc/environment",
            "PATH=/usr/bin\nXDG_SCREENSHOTS_DIR=/shots/\n",
        )
        .dir("/shots");
        for (value, source) in [("$HOME/", dirs), ("$HOME/missing", HOME)] {
            tree.file(dirs, format!("XDG_PICTURES_DIR=\"{value}\"\n"));
            let result = findings(&CaptureFolders, &tree);
            assert_eq!(result.len(), 1, "{result:?}");
            assert_eq!(result[0].sessions, [Session::I3, Session::Sway]);
            assert_eq!(result[0].evidence[1].path.as_deref(), Some(source));
        }
        for value in ["/", "//", "$HOME/Pictures//", "$HOMELESS/Pictures"] {
            tree.file(dirs, format!("XDG_PICTURES_DIR=\"{value}\"\n"));
            assert!(findings(&CaptureFolders, &tree).is_empty(), "{value}");
        }
        tree.file(dirs, "XDG_PICTURES_DIR=\"/shots\"\n");
        assert!(findings(&CaptureFolders, &tree).is_empty());

        tree.file(dirs, "XDG_PICTURES_DIR=\"/picture-file\"\n")
            .file("/picture-file", "");
        let result = findings(&CaptureFolders, &tree);
        assert_eq!(result.len(), 1, "{result:?}");
        assert_eq!(result[0].sessions, [Session::I3]);
        assert_eq!(result[0].severity, Severity::Error);
        assert_eq!(result[0].evidence, [at(dirs, Some(1))]);
    }

    #[test]
    fn grimshot_1_8_accepts_spaces_in_the_save_path() {
        let tree = regolith(&package("grimshot", "1.8"));
        let dirs = "/home/user/.config/user-dirs.dirs";
        tree.script("/usr/bin/grimshot", "exit 0");
        tree.file(
            "/home/user/.config/regolith3/sway/config",
            "bindsym Print exec grimshot save screen\n",
        )
        .file("/etc/environment", "PATH=/usr/bin\n")
        .file(dirs, "XDG_SCREENSHOTS_DIR=\"/missing folder\"\n");
        let result = findings(&CaptureFolders, &tree);
        assert_eq!(result.len(), 1, "{result:?}");
        assert_eq!(result[0].sessions, [Session::Sway]);
        assert_eq!(result[0].evidence, [at(dirs, Some(1))]);
        assert!(result[0].message.contains("/missing folder"));

        tree.file(
            "/var/lib/dpkg/status",
            [
                package("regolith-session-flashback", "1"),
                package("regolith-session-sway", "1"),
                package("grimshot", "1.7"),
            ]
            .concat(),
        );
        assert!(findings(&CaptureFolders, &tree).is_empty());
    }

    #[test]
    fn destination_inference_requires_a_supported_config_home_and_an_implicit_save() {
        let tree = regolith(&package("grimshot", "1.7"));
        let config = "/etc/regolith/sway/config";
        let dirs = "/home/user/.config/user-dirs.dirs";
        tree.script("/usr/bin/grimshot", "exit 0");
        tree.file("/etc/environment", "PATH=/usr/bin\n")
            .file(
                config,
                "bindsym Print exec grimshot save screen /tmp/shot.png\n",
            )
            .file(
                dirs,
                "XDG_SCREENSHOTS_DIR=/missing\nXDG_PICTURES_DIR=\"/picture-file\"\n",
            )
            .file("/picture-file", "");
        let result = findings(&CaptureFolders, &tree);
        assert_eq!(result.len(), 1, "{result:?}");
        assert_eq!(result[0].sessions, [Session::I3]);
        assert_eq!(result[0].evidence, [at(dirs, Some(2))]);

        tree.file(config, "bindsym Print exec grimshot save screen\n")
            .file(
                "/etc/environment",
                "PATH=/usr/bin\nXDG_CONFIG_HOME=relative\n",
            );
        assert!(findings(&CaptureFolders, &tree).is_empty());

        let custom_dirs = "/shared settings/user-dirs.dirs";
        tree.file(
            "/etc/environment",
            "PATH=/usr/bin\nXDG_CONFIG_HOME=\"/shared settings\"\n",
        )
        .file(custom_dirs, "XDG_SCREENSHOTS_DIR=/missing\n");
        let world = World::read(&context(&tree)).unwrap();
        let model = world
            .models
            .iter()
            .find(|model| model.spec.session == Session::Sway)
            .unwrap();
        assert!(has_implicit_save(&world, model).unwrap());
        assert_eq!(
            config_home(&model.env.window_manager, Some(HOME)).as_deref(),
            Some("/shared settings")
        );
        assert!(findings(&CaptureFolders, &tree).is_empty());
    }
}
