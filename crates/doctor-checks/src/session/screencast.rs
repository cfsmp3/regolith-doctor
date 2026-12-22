use std::collections::BTreeSet;
use std::io::ErrorKind;

use doctor_core::kanshi::{Kanshi, KanshiVersion};
use doctor_core::rootfs::{FileKind, FsError};
use doctor_core::session::{join, portal::older_than};
use doctor_core::{CheckError, Evidence, Finding, FixClass, Session, Severity};

use super::capture::resolves;
use super::capture_folders::config_home;
use super::{ScreencastPicker, World, at, finding};

const BACKEND: &str = "xdg-desktop-portal-wlr";
const IGNORED: &str = "/etc/xdg/xdg-regolith-wayland/xdg-desktop-portal-wlr";

#[derive(Default)]
struct Picker<'a> {
    kind: Option<(&'a str, u32)>,
    command: Option<(&'a str, u32)>,
    output: Option<&'a str>,
}

impl<'a> Picker<'a> {
    fn read(text: &'a str) -> Self {
        let mut out = Self::default();
        let mut screencast = false;
        for (index, line) in text.lines().enumerate() {
            let line = line.trim();
            if line.starts_with([';', '#']) {
                continue;
            }
            if let Some(section) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
                screencast = section == "screencast";
                continue;
            }
            if screencast {
                if let Some((key, value)) = line.split_once('=') {
                    let value = value.trim();
                    let index = index as u32 + 1;
                    match key.trim() {
                        "chooser_type" => out.kind = Some((value, index)),
                        "chooser_cmd" if !value.is_empty() => out.command = Some((value, index)),
                        "output_name" if !value.is_empty() => out.output = Some(value),
                        _ => {}
                    }
                }
            }
        }
        out
    }
}

fn assignment(word: &str) -> Option<&str> {
    let (name, _) = word.split_once('=')?;
    let mut chars = name.bytes();
    (chars
        .next()
        .is_some_and(|b| b == b'_' || b.is_ascii_alphabetic())
        && chars.all(|b| b == b'_' || b.is_ascii_alphanumeric()))
    .then_some(name)
}

fn chooser_program(command: &str) -> Option<&str> {
    if command.contains([
        ';', '|', '&', '<', '>', '(', ')', '$', '\x60', '*', '?', '[', '~', '#', '\'', '"', '\\',
        '\n',
    ]) {
        return None;
    }
    for word in command.split_ascii_whitespace() {
        if let Some(name) = assignment(word) {
            if name == "PATH" {
                return None;
            }
            continue;
        }
        if word.contains('/') && !word.starts_with('/') {
            return None;
        }
        return (!shell_word(word)).then_some(word);
    }
    None
}

fn shell_word(word: &str) -> bool {
    matches!(
        word,
        "!" | "."
            | ":"
            | "{"
            | "}"
            | "alias"
            | "bg"
            | "bind"
            | "break"
            | "builtin"
            | "caller"
            | "case"
            | "cd"
            | "command"
            | "compgen"
            | "complete"
            | "compopt"
            | "continue"
            | "coproc"
            | "declare"
            | "dirs"
            | "disown"
            | "do"
            | "done"
            | "echo"
            | "elif"
            | "else"
            | "enable"
            | "esac"
            | "eval"
            | "exec"
            | "exit"
            | "export"
            | "false"
            | "fc"
            | "fg"
            | "fi"
            | "for"
            | "function"
            | "getopts"
            | "hash"
            | "help"
            | "history"
            | "if"
            | "in"
            | "jobs"
            | "kill"
            | "let"
            | "local"
            | "logout"
            | "mapfile"
            | "popd"
            | "printf"
            | "pushd"
            | "pwd"
            | "read"
            | "readarray"
            | "readonly"
            | "return"
            | "select"
            | "set"
            | "shift"
            | "shopt"
            | "source"
            | "test"
            | "then"
            | "time"
            | "times"
            | "trap"
            | "true"
            | "type"
            | "typeset"
            | "ulimit"
            | "umask"
            | "unalias"
            | "unset"
            | "until"
            | "wait"
            | "while"
    )
}

fn multiple_outputs(world: &World) -> Result<bool, CheckError> {
    let Some(home) = world.inputs.home.as_deref() else {
        return Ok(false);
    };
    let version = world
        .inputs
        .installed
        .get("kanshi")
        .and_then(|version| match world.inputs.system {
            doctor_core::installed::PackageSystem::Dpkg => KanshiVersion::from_debian(version),
            doctor_core::installed::PackageSystem::Rpm => KanshiVersion::from_rpm(version),
        })
        .unwrap_or(KanshiVersion::V1_9);
    let config = join(home, ".config/regolith3/kanshi/config");
    let kanshi = Kanshi::load_as(&world.inputs.fs, &config, Some(home), version)?;
    Ok(kanshi.is_some_and(|data| {
        data.criteria
            .iter()
            .map(|criterion| &criterion.name)
            .collect::<BTreeSet<_>>()
            .len()
            > 1
    }))
}

fn result(severity: Severity, message: String, evidence: Vec<Evidence>, advice: &str) -> Finding {
    finding(
        ScreencastPicker::ID,
        severity,
        &[Session::Sway],
        message,
        evidence,
        FixClass::ReportOnly,
        advice,
    )
}

pub(super) fn run(world: &World) -> Result<Vec<Finding>, CheckError> {
    let Some(version) = world.inputs.installed.get(BACKEND) else {
        return Ok(Vec::new());
    };
    let Some(model) = world
        .models
        .iter()
        .find(|m| m.spec.session == Session::Sway)
    else {
        return Ok(Vec::new());
    };
    let Some(prefix) = config_home(&model.env.session, world.inputs.home.as_deref()) else {
        return Ok(Vec::new());
    };
    let fs = &world.inputs.fs;
    let from_env = model.env.session.get("XDG_CURRENT_DESKTOP");
    let desktops = match from_env {
        Some(var) => {
            let Some(known) = var.value.text() else {
                return Ok(Vec::new());
            };
            known
                .split(':')
                .filter(|name| !name.is_empty())
                .collect::<Vec<_>>()
        }
        None => model.desktops.iter().map(String::as_str).collect(),
    };
    let names = desktops.into_iter().chain(["config"]).collect::<Vec<_>>();
    let candidates = |prefix: &str| {
        let dir = join(prefix, BACKEND);
        names.iter().map(move |name| join(&dir, name))
    };
    let mut winner = None;
    for (index, prefix) in [&prefix, "/etc/xdg"].into_iter().enumerate() {
        for path in candidates(prefix) {
            let stat = match fs.stat(&path) {
                Ok(Some(stat)) if stat.mode & 0o444 != 0 => stat,
                Ok(_) => continue,
                Err(FsError::Io { source, .. }) if source.kind() == ErrorKind::PermissionDenied => {
                    continue;
                }
                Err(error) => return Err(error.into()),
            };
            if stat.kind != FileKind::File {
                return Ok(Vec::new());
            }
            match fs.read_to_string(&path) {
                Ok(Some(text)) => {
                    winner = Some((index, path, text));
                    break;
                }
                Ok(None) => {}
                Err(FsError::Io { source, .. }) if source.kind() == ErrorKind::PermissionDenied => {
                }
                Err(error) => return Err(error.into()),
            }
        }
        if winner.is_some() {
            break;
        }
    }
    let mut out = Vec::new();
    let picker = winner
        .as_ref()
        .map_or_else(Picker::default, |(_, _, text)| Picker::read(text));
    let (kind, kind_line) = picker.kind.map_or(("default", None), |(kind, i)| {
        (if kind.is_empty() { "default" } else { kind }, Some(i))
    });
    let path = model.session_path();
    let evidence = |line| {
        let file = winner.as_ref().map_or_else(
            || join(&join(&prefix, BACKEND), "config"),
            |(_, p, _)| p.clone(),
        );
        vec![at(&file, line)]
    };
    match kind {
        "simple" | "dmenu" => {
            let missing = match picker.command {
                None => Some((format!("The {kind} picker has no chooser_cmd"), kind_line)),
                Some((command, line)) => match chooser_program(command) {
                    Some(program) if !resolves(world, program, path.as_deref())? => Some((
                        format!("The picker program {program} cannot be resolved"),
                        Some(line),
                    )),
                    _ => None,
                },
            };
            if let Some((reason, line)) = missing {
                out.push(result(
                    Severity::Warning,
                    format!("{reason}. Requests that reach the picker fail."),
                    evidence(line),
                    "Set chooser_cmd to an executable available in the session.",
                ));
            }
        }
        "default" => {
            let older = |bound| older_than(world.inputs.system, version, bound);
            let old = older("0.8");
            let mut choosers = vec!["slurp", "wofi", "bemenu"];
            if !old {
                choosers.extend(["wmenu", "rofi"]);
            }
            if !older("0.8.2") {
                choosers.extend(["mew", "fuzzel"]);
            }
            let mut found = false;
            for chooser in choosers {
                if resolves(world, chooser, path.as_deref())? {
                    found = true;
                    break;
                }
            }
            if !found {
                if !old {
                    out.push(result(Severity::Warning, "No default screen-share picker can run. Requests that reach the picker fail.".into(),
                        evidence(kind_line), "Install a default picker or configure an executable chooser."));
                } else if multiple_outputs(world)? {
                    out.push(result(Severity::Info, "No default screen-share picker can run. Requests that reach it share an arbitrary monitor.".into(),
                        evidence(kind_line), "Install a default picker or configure an executable chooser."));
                }
            }
        }
        "none" => {
            if picker.output.is_none() && multiple_outputs(world)? {
                out.push(result(
                    Severity::Info,
                    "Requests that reach the picker share the first monitor without asking.".into(),
                    evidence(kind_line),
                    "Set output_name or configure a picker.",
                ));
            }
        }
        _ => return Ok(Vec::new()),
    }
    if let Some((0, user, _)) = &winner {
        for system in candidates("/etc/xdg") {
            if fs.kind(&system)? == FileKind::File && system != *user {
                out.push(result(
                    Severity::Info,
                    "The selected user picker configuration shadows the system file.".into(),
                    vec![Evidence::file(user), Evidence::file(&system)],
                    "Edit the winning configuration to change picker behavior.",
                ));
                break;
            }
        }
    }
    for name in fs.read_dir(IGNORED)? {
        let path = join(IGNORED, &name);
        if fs.kind(&path)? != FileKind::File {
            continue;
        }
        let mut places = vec![Evidence::file(&path)];
        if let Some((_, winner, _)) = &winner {
            places.push(Evidence::file(winner));
        }
        out.push(result(
            Severity::Info,
            format!("The wlr backend never reads {path} from XDG_CONFIG_DIRS."),
            places,
            "Place the settings in the backend's user or system configuration.",
        ));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::fixture::{HOME, context, package, regolith, run as findings};
    use doctor_core::testutil::{Rpm, rpm_database};

    #[test]
    fn picker_retains_the_last_effective_values_and_lines() {
        let picker = Picker::read(concat!(
            "[screencast]\n",
            "chooser_type=simple\n",
            "chooser_cmd=picker\n",
            "chooser_cmd=\n",
            "output_name=eDP-1\n",
            "output_name=\n",
            "chooser_type=\n",
            "[other]\n",
            "chooser_cmd=ignored\n",
        ));
        assert_eq!(picker.kind, Some(("", 7)));
        assert_eq!(picker.command, Some(("picker", 3)));
        assert_eq!(picker.output, Some("eDP-1"));
    }

    #[test]
    fn chooser_accepts_simple_programs_and_inherits_the_session_path() {
        assert_eq!(
            chooser_program("MODE=menu /usr/bin/picker -d"),
            Some("/usr/bin/picker")
        );
        assert_eq!(chooser_program("picker -d"), Some("picker"));
        assert_eq!(chooser_program("PATH=/usr/bin picker"), None);
        assert_eq!(chooser_program("bin/picker"), None);
        assert_eq!(chooser_program("picker | other"), None);
        assert_eq!(chooser_program("MODE=menu"), None);
        assert_eq!(chooser_program("echo picker"), None);
    }

    #[test]
    fn user_picker_takes_precedence_and_missing_chooser_names_its_line() {
        let tree = regolith(&package(BACKEND, "0.8.2"));
        let user = format!("{HOME}/.config/{BACKEND}/Regolith-Wayland");
        let system = format!("/etc/xdg/{BACKEND}/config");
        let ignored = format!("{IGNORED}/config");
        tree.file(
            &user,
            "# selected for Regolith\n[screencast]\nchooser_type=simple\nchooser_cmd=/opt/picker\n",
        )
        .file(&system, "[screencast]\nchooser_type=none\n")
        .file(&ignored, "[screencast]\nchooser_type=none\n")
        .dir(&format!("{IGNORED}/ignored-directory"));
        let result = findings(&ScreencastPicker, &tree);
        assert_eq!(result.len(), 3, "{result:?}");
        assert_eq!(result[0].severity, Severity::Warning);
        assert_eq!(result[0].evidence, [at(&user, Some(4))]);
        assert_eq!(
            result[1].evidence,
            [Evidence::file(&user), Evidence::file(&system)]
        );
        assert_eq!(
            result[2].evidence,
            [Evidence::file(&ignored), Evidence::file(&user)]
        );

        tree.file(&user, "[screencast]\nchooser_type=dmenu\n");
        let result = findings(&ScreencastPicker, &tree);
        assert_eq!(result[0].evidence, [at(&user, Some(2))]);
        assert!(result[0].message.contains("has no chooser_cmd"));

        tree.file(
            &user,
            "[screencast]\nchooser_type=dmenu\nchooser_cmd=/opt/picker\n",
        );
        tree.script("/opt/picker", "exit 0");
        let result = findings(&ScreencastPicker, &tree);
        assert_eq!(result.len(), 2, "{result:?}");
        assert!(result.iter().all(|f| f.severity == Severity::Info));

        tree.file(&user, "[screencast]\nchooser_type=unsupported\n");
        assert!(findings(&ScreencastPicker, &tree).is_empty());
    }

    #[test]
    fn picker_fallback_depends_on_backend_version_and_monitor_configuration() {
        let config = format!("/etc/xdg/{BACKEND}/config");
        for (version, severity, message) in [
            ("0.7.1", Severity::Info, "arbitrary monitor"),
            (
                "0.8.2",
                Severity::Warning,
                "requests that reach the picker fail",
            ),
        ] {
            let tree = regolith(&format!(
                "{}{}",
                package(BACKEND, version),
                package("kanshi", "1.9")
            ));
            tree.file(
                "/etc/environment",
                "PATH=/usr/bin\nXDG_CURRENT_DESKTOP=Other:Regolith-Wayland\n",
            )
            .file(
                &format!("{HOME}/.config/regolith3/kanshi/config"),
                "profile {\n output eDP-1 enable\n output DP-1 enable\n}\n",
            )
            .file(&config, "[screencast]\nchooser_type=\n");
            let result = findings(&ScreencastPicker, &tree);
            assert_eq!(result.len(), 1, "{result:?}");
            assert_eq!(result[0].severity, severity);
            assert!(result[0].message.to_lowercase().contains(message));
            assert_eq!(result[0].evidence, [at(&config, Some(2))]);

            tree.file(&config, "[screencast]\nchooser_type=none\n");
            let result = findings(&ScreencastPicker, &tree);
            assert_eq!(result.len(), 1, "{result:?}");
            assert_eq!(result[0].severity, Severity::Info);
            assert!(result[0].message.contains("first monitor"));
            tree.file(
                &config,
                "[screencast]\nchooser_type=none\noutput_name=DP-1\n",
            );
            assert!(findings(&ScreencastPicker, &tree).is_empty());

            tree.file(&config, "[screencast]\nchooser_type=default\n");
            tree.script("/usr/bin/slurp", "exit 0");
            assert!(findings(&ScreencastPicker, &tree).is_empty());
        }
    }

    #[test]
    fn picker_skips_unreadable_files_but_stops_at_a_directory() {
        use std::os::unix::fs::PermissionsExt;
        let tree = regolith(&package(BACKEND, "0.8.2"));
        let first = format!("{HOME}/.config/{BACKEND}/Regolith-Wayland");
        let config = format!("/etc/xdg/{BACKEND}/config");
        tree.file(&first, "[screencast]\nchooser_type=none\n")
            .file(&config, "[screencast]\nchooser_type=simple\n");
        std::fs::set_permissions(tree.path(&first), std::fs::Permissions::from_mode(0o000))
            .unwrap();
        let result = findings(&ScreencastPicker, &tree);
        assert_eq!(result.len(), 1, "{result:?}");
        assert_eq!(result[0].evidence, [at(&config, Some(2))]);

        std::fs::remove_file(tree.path(&first)).unwrap();
        tree.dir(&first);
        assert!(findings(&ScreencastPicker, &tree).is_empty());

        std::fs::remove_dir(tree.path(&first)).unwrap();
        tree.link(&first, "Regolith-Wayland");
        assert!(doctor_core::Check::run(&ScreencastPicker, &context(&tree)).is_err());
    }

    #[test]
    fn picker_selection_uses_the_session_desktops_and_an_absolute_config_home() {
        let tree = regolith(&package(BACKEND, "0.8.2"));
        let installed = "/etc/xdg/xdg-desktop-portal-wlr/Regolith-Wayland";
        let custom = "/preferences/xdg-desktop-portal-wlr/Custom";
        tree.file(installed, "[screencast]\nchooser_type=dmenu\n")
            .file(custom, "[screencast]\nchooser_type=simple\n");

        let mut world = World::read(&context(&tree)).unwrap();
        let sway = world
            .models
            .iter_mut()
            .find(|m| m.spec.session == Session::Sway)
            .unwrap();
        sway.env.session.remove("XDG_CURRENT_DESKTOP");
        let result = run(&world).unwrap();
        assert_eq!(result.len(), 1, "{result:?}");
        assert_eq!(result[0].evidence, [at(installed, Some(2))]);

        tree.file(
            "/etc/environment",
            "XDG_CURRENT_DESKTOP=Custom\nXDG_CONFIG_HOME=/preferences\n",
        );
        let result = findings(&ScreencastPicker, &tree);
        assert_eq!(result.len(), 1, "{result:?}");
        assert_eq!(result[0].evidence, [at(custom, Some(2))]);
        for command in ["chooser | other", "PATH=/opt/bin chooser"] {
            tree.file(
                custom,
                format!("[screencast]\nchooser_type=simple\nchooser_cmd={command}\n"),
            );
            assert!(findings(&ScreencastPicker, &tree).is_empty(), "{command}");
        }

        tree.file("/etc/environment", "XDG_CONFIG_HOME=preferences\n");
        assert!(findings(&ScreencastPicker, &tree).is_empty());
        tree.file("/etc/environment", "").file(
            "/etc/security/pam_env.conf",
            "XDG_CURRENT_DESKTOP DEFAULT=${OTHER}\n",
        );
        assert!(findings(&ScreencastPicker, &tree).is_empty());
    }

    #[test]
    fn default_picker_candidates_follow_backend_releases() {
        for (version, available) in [("0.7.1", 3), ("0.8.0", 5), ("0.8.2", 7)] {
            let tree = regolith(&format!(
                "{}{}",
                package(BACKEND, version),
                package("kanshi", "1.9"),
            ));
            tree.file("/etc/environment", "PATH=/usr/bin\n").file(
                "/home/user/.config/regolith3/kanshi/config",
                "profile {\n output eDP-1 enable\n output DP-1 enable\n}\n",
            );
            for (index, name) in ["slurp", "wofi", "bemenu", "wmenu", "rofi", "mew", "fuzzel"]
                .into_iter()
                .enumerate()
            {
                let program = format!("/usr/bin/{name}");
                tree.script(&program, "exit 0");
                let result = findings(&ScreencastPicker, &tree);
                if index < available {
                    assert!(result.is_empty(), "{version} {name}: {result:?}");
                } else {
                    assert_eq!(result.len(), 1, "{version} {name}: {result:?}");
                    assert_eq!(
                        result[0].severity,
                        if available == 3 {
                            Severity::Info
                        } else {
                            Severity::Warning
                        }
                    );
                }
                std::fs::remove_file(tree.path(&program)).unwrap();
            }
        }
    }

    #[test]
    fn fedora_picker_fallback_uses_the_rpm_versions() {
        let tree = regolith("");
        let backend = Rpm {
            version: "0.7.1".into(),
            ..Rpm::new(BACKEND)
        };
        let kanshi = Rpm {
            version: "1.9.0".into(),
            ..Rpm::new("kanshi")
        };
        tree.file("/etc/os-release", "ID=fedora\nVERSION_ID=45\n")
            .file(
                doctor_core::rpmdb::PATHS[0],
                rpm_database(&[Rpm::regolith("regolith-session-sway"), backend, kanshi]),
            )
            .file(
                "/home/user/.config/regolith3/kanshi/config",
                "profile {\n output eDP-1 enable\n output DP-1 enable\n}\n",
            );
        let result = findings(&ScreencastPicker, &tree);
        assert_eq!(result.len(), 1, "{result:?}");
        assert_eq!(result[0].sessions, [Session::Sway]);
        assert_eq!(result[0].severity, Severity::Info);
        assert!(result[0].message.contains("arbitrary monitor"));
    }

    #[test]
    fn an_old_picker_needs_multiple_known_outputs_to_report_a_fallback() {
        let tree = regolith(&package(BACKEND, "0.7.1"));
        let config = "/etc/xdg/xdg-desktop-portal-wlr/config";
        let ignored = format!("{IGNORED}/config");
        assert!(findings(&ScreencastPicker, &tree).is_empty());
        tree.file(&ignored, "[screencast]\nchooser_type=none\n");
        let result = findings(&ScreencastPicker, &tree);
        assert_eq!(result.len(), 1, "{result:?}");
        assert_eq!(result[0].evidence, [Evidence::file(&ignored)]);
        std::fs::remove_file(tree.path(&ignored)).unwrap();

        tree.file(config, "[screencast]\nchooser_type=none\n")
            .file("/etc/environment", "XDG_CONFIG_HOME=/config\n");
        let mut cx = context(&tree);
        cx.home = None;
        assert!(
            doctor_core::Check::run(&ScreencastPicker, &cx)
                .unwrap()
                .is_empty()
        );

        let mut world = World::read(&context(&tree)).unwrap();
        world
            .models
            .retain(|model| model.spec.session == Session::I3);
        assert_eq!(world.models.len(), 1);
        assert!(run(&world).unwrap().is_empty());
    }

    #[test]
    fn picker_falls_back_when_access_is_denied_and_propagates_other_read_errors() {
        use std::fs::{File, Permissions, set_permissions, symlink_metadata};
        use std::os::unix::fs::PermissionsExt;
        use std::path::Path;

        let tree = regolith(&package(BACKEND, "0.8.2"));
        let user_dir = "/home/user/.config/xdg-desktop-portal-wlr";
        let user = "/home/user/.config/xdg-desktop-portal-wlr/Regolith-Wayland";
        let system = "/etc/xdg/xdg-desktop-portal-wlr/config";
        tree.file(user, "[screencast]\nchooser_type=none\n")
            .file(system, "[screencast]\nchooser_type=simple\n");
        set_permissions(tree.path(user_dir), Permissions::from_mode(0o600)).unwrap();
        if symlink_metadata(tree.path(user)).is_err() {
            let result = findings(&ScreencastPicker, &tree);
            assert_eq!(result.len(), 1, "{result:?}");
            assert_eq!(result[0].evidence, [at(system, Some(2))]);
        }
        set_permissions(tree.path(user_dir), Permissions::from_mode(0o700)).unwrap();

        set_permissions(tree.path(user), Permissions::from_mode(0o040)).unwrap();
        if File::open(tree.path(user)).is_err() {
            let result = findings(&ScreencastPicker, &tree);
            assert_eq!(result.len(), 1, "{result:?}");
            assert_eq!(result[0].evidence, [at(system, Some(2))]);
        }
        set_permissions(tree.path(user), Permissions::from_mode(0o600)).unwrap();
        File::create(tree.path(user))
            .unwrap()
            .set_len(doctor_core::rootfs::MAX_FILE_SIZE + 1)
            .unwrap();
        assert!(matches!(
            doctor_core::Check::run(&ScreencastPicker, &context(&tree)),
            Err(CheckError::Fs(FsError::TooLarge(path))) if path == Path::new(user)
        ));
    }
}
