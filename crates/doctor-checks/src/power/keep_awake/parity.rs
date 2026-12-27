//! Keep-awake requests specific to one session.

use doctor_core::fix::Proposal;
use doctor_core::session::SessionModel;
use doctor_core::wm::lines::first_word;
use doctor_core::wm::xwayland::{Mode, Xwayland};
use doctor_core::wm::{self, Config};
use doctor_core::{CheckError, Evidence, Session, Severity};

use super::{
    Facts, add_home_units, configured_launches, drop_criteria, home_units, join, report,
    split_commands,
};

const WPII: &str = "wayland-pipewire-idle-inhibit";

fn quiet_backend(value: &str) -> bool {
    matches!(value, "d-bus" | "dbus" | "dry-run")
}

#[derive(Default)]
struct WaylandOptions<'a> {
    backend: Option<bool>,
    config: Option<&'a str>,
}

fn wayland_options(args: &[String]) -> WaylandOptions<'_> {
    let mut options = WaylandOptions::default();
    let mut args = args.iter().map(String::as_str);
    while let Some(arg) = args.next() {
        let (flag, attached) = arg
            .split_once('=')
            .map_or((arg, None), |(flag, value)| (flag, Some(value)));
        match flag {
            "--" => break,
            "-b" | "--d-bus" | "-n" | "--dry-run" => options.backend = Some(true),
            "-h" | "--help" | "-V" | "--version" => {
                options.backend = Some(true);
                break;
            }
            "-w" | "--wayland" => options.backend = Some(false),
            "-i" | "--idle-inhibitor" => {
                options.backend = attached.or_else(|| args.next()).map(quiet_backend);
            }
            "-c" | "--config" => options.config = attached.or_else(|| args.next()),
            "-v" | "--verbosity" | "-d" | "--media-minimum-duration" => {
                if attached.is_none() {
                    args.next();
                }
            }
            _ if flag.starts_with("-i") => options.backend = Some(quiet_backend(&arg[2..])),
            _ if flag.starts_with("-c") => options.config = Some(&arg[2..]),
            _ => {}
        }
    }
    options
}

fn config_backend(text: &str) -> bool {
    text.parse::<toml::Table>().ok().is_some_and(|table| {
        table
            .get("idle_inhibitor")
            .and_then(toml::Value::as_str)
            .is_some_and(quiet_backend)
    })
}

fn wayland_only(facts: &Facts, model: &SessionModel, args: &[String]) -> Result<bool, CheckError> {
    let options = wayland_options(args);
    if let Some(quiet) = options.backend {
        return Ok(!quiet);
    }
    let path = match options.config {
        Some(path) if path.starts_with('/') => Some(path.to_owned()),
        Some(path) => facts.inputs.in_home(path),
        None => model
            .env
            .session_value("XDG_CONFIG_HOME")
            .filter(|path| path.starts_with('/'))
            .map(str::to_owned)
            .or_else(|| facts.inputs.in_home(".config"))
            .map(|dir| join(&dir, &format!("{WPII}/config.toml"))),
    };
    let Some(path) = path else {
        return Ok(true);
    };
    Ok(!facts
        .fs
        .read_to_string(&path)?
        .is_some_and(|text| config_backend(&text)))
}

fn logind_lock(args: &[String]) -> bool {
    let mut what = "idle:sleep:shutdown";
    let mut mode = "block";
    let mut args = args.iter().map(String::as_str);
    while let Some(arg) = args.next() {
        let (flag, attached) = arg
            .split_once('=')
            .map_or((arg, None), |(flag, value)| (flag, Some(value)));
        match flag {
            "--what" => {
                let Some(value) = attached.or_else(|| args.next()) else {
                    return false;
                };
                what = value;
            }
            "--mode" => {
                let Some(value) = attached.or_else(|| args.next()) else {
                    return false;
                };
                mode = value;
            }
            "--who" | "--why" => {
                if attached.is_none() {
                    args.next();
                }
            }
            "--no-ask-password" | "--no-pager" | "--no-legend" => {}
            "--list" | "--help" | "--version" | "-h" => return false,
            "--" => return args.next().is_some() && blocking_idle(what, mode),
            _ if !flag.starts_with('-') => return blocking_idle(what, mode),
            _ => return false,
        }
    }
    false
}

fn blocking_idle(what: &str, mode: &str) -> bool {
    what.split(':').any(|part| part == "idle") && matches!(mode, "block" | "block-weak")
}

fn pointer_only(mut args: &[String]) -> bool {
    if args.first().is_some_and(|arg| arg == "--") {
        args = &args[1..];
    }
    let mut pointer = false;
    while let Some((command, rest)) = args.split_first() {
        let mut count = match command.as_str() {
            "click" | "mousedown" | "mouseup" => 1,
            "mousemove" | "mousemove_relative" => 2,
            _ => return false,
        };
        args = rest;
        while let Some((option, rest)) = args.split_first() {
            let (flag, attached) = option
                .split_once('=')
                .map_or((option.as_str(), false), |(flag, _)| (flag, true));
            match flag {
                "--" => {
                    args = rest;
                    break;
                }
                "--sync" | "--clearmodifiers" | "--polar" | "-p" | "-c" => args = rest,
                "--window" | "--screen" | "--repeat" | "--delay" | "-w" | "-d" => {
                    let Some(rest) = rest.get(usize::from(!attached)..) else {
                        return false;
                    };
                    args = rest;
                }
                _ if flag.len() > 2 && (flag.starts_with("-w") || flag.starts_with("-d")) => {
                    args = rest
                }
                _ => break,
            }
        }
        let restore = command == "mousemove" && args.first().is_some_and(|arg| arg == "restore");
        if restore {
            count = 1;
        }
        let Some((values, rest)) = args.split_at_checked(count) else {
            return false;
        };
        if !restore && !values.iter().all(|value| value.parse::<i32>().is_ok()) {
            return false;
        }
        args = rest;
        pointer = true;
    }
    pointer
}

fn idle_rules(config: &Config) -> impl Iterator<Item = Evidence> {
    config.statements.iter().flat_map(move |statement| {
        if statement.in_block || statement.opens {
            return Vec::new();
        }
        let commands = match statement.keyword.as_str() {
            "for_window" => first_word(&statement.text).1,
            "inhibit_idle" => &statement.text,
            _ => return Vec::new(),
        };
        let origin = config.origin(statement.file, statement.line);
        split_commands(commands)
            .into_iter()
            .filter_map(|command| drop_criteria(command.trim()))
            .filter(|command| first_word(command).0.eq_ignore_ascii_case("inhibit_idle"))
            .map(|_| Evidence::file(&origin.path).at_line(origin.line))
            .collect()
    })
}

pub(in crate::power) fn pwr017(facts: &Facts) -> Result<Vec<Proposal>, CheckError> {
    let mut out = Vec::new();
    if facts.installed_sessions().next().is_none() {
        return Ok(out);
    }
    let world = wm::World::read(&facts.fs, facts.home.as_deref());
    let home = home_units(&facts.inputs)?;
    let i3_installed = world.is_installed(Session::I3);
    for judged in facts.installed_sessions() {
        let session = judged.info.session;
        let config = world.config(&facts.fs, session);
        let sway = session == Session::Sway;
        if sway && i3_installed {
            for evidence in idle_rules(&config) {
                out.push(report(super::super::KeepAwakeParity::ID, session, "inhibit-idle-rule",
                    Severity::Info, [evidence],
                    "Windows matching this sway rule can prevent idle. i3 has no inhibit_idle command.",
                    "Use a session-appropriate idle inhibitor for these windows in i3."));
            }
        }
        let xwayland = sway && Xwayland::read(&config).mode != Mode::Disabled;
        let mut launches = configured_launches(facts, &judged.model, &config)?;
        add_home_units(&mut launches, &home, None);
        for launch in launches {
            let (program, args) = launch.command();
            let (kind, message, advice) = match (session, program) {
                (Session::I3, WPII) if wayland_only(facts, &judged.model, args)? => (
                    "wayland-only",
                    "This Wayland idle inhibitor cannot take an idle lock in i3.",
                    "Select the D-Bus backend so idle requests reach org.freedesktop.ScreenSaver.",
                ),
                (Session::Sway, "xdotool") if xwayland && pointer_only(args) => (
                    "x11-only",
                    "xdotool pointer input in Xwayland never resets sway's idle timers.",
                    "Use sway's native idle-inhibit protocol to keep the session awake.",
                ),
                (Session::I3, "systemd-inhibit") if logind_lock(args) => (
                    "logind-lock",
                    "The i3 session never reads logind idle locks.",
                    "Use an inhibitor that sends an org.freedesktop.ScreenSaver request.",
                ),
                _ => continue,
            };
            out.push(report(
                super::super::KeepAwakeParity::ID,
                session,
                kind,
                Severity::Warning,
                [launch.evidence()],
                message,
                advice,
            ));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(input: &str) -> Vec<String> {
        wm::program_words(input)
    }

    #[test]
    fn backend_flags_and_config() {
        for input in [
            "-b",
            "--d-bus",
            "-i d-bus",
            "-i=d-bus",
            "-id-bus",
            "--idle-inhibitor d-bus",
            "--idle-inhibitor=d-bus",
            "-n",
            "--dry-run",
            "-i dry-run",
            "-h --wayland",
            "--version --wayland",
        ] {
            assert_eq!(
                wayland_options(&words(input)).backend,
                Some(true),
                "{input}"
            );
        }
        for input in ["-w", "--wayland", "-i wayland", "--idle-inhibitor=wayland"] {
            assert_eq!(
                wayland_options(&words(input)).backend,
                Some(false),
                "{input}"
            );
        }
        for input in [
            "-c /etc/xdg/custom",
            "-c=/etc/xdg/custom",
            "-c/etc/xdg/custom",
            "--config /etc/xdg/custom",
            "--config=/etc/xdg/custom",
        ] {
            let args = words(input);
            assert_eq!(
                wayland_options(&args).config,
                Some("/etc/xdg/custom"),
                "{input}"
            );
            assert_eq!(wayland_options(&args).backend, None);
        }
        for value in ["d-bus", "dbus", "dry-run"] {
            assert!(config_backend(&format!("idle_inhibitor = '{value}'")));
        }
        assert!(!config_backend("idle_inhibitor = 'wayland'"));
        assert!(!config_backend("[other]\nidle_inhibitor = 'd-bus'"));
        let args = words("--config=/etc/xdg/custom --wayland");
        assert_eq!(wayland_options(&args).backend, Some(false));
        let args = words("-d -b --verbosity=info --unknown -- --wayland");
        assert_eq!(wayland_options(&args).backend, None);
    }

    #[test]
    fn blocking_idle_locks() {
        for input in [
            "sleep 1",
            "--what=idle:sleep --mode=block sleep 1",
            "--mode block-weak --what shutdown:idle sleep 1",
            "--why test sleep --what=sleep",
            "--who recorder --no-ask-password --no-pager --no-legend sleep 1",
        ] {
            assert!(logind_lock(&words(input)), "{input}");
        }
        for input in [
            "--what=sleep:shutdown sleep 1",
            "--what=notidle sleep 1",
            "--what=idle --mode delay sleep 1",
            "--list",
            "--what",
            "--mode",
            "--unknown sleep 1",
            "",
        ] {
            assert!(!logind_lock(&words(input)), "{input}");
        }
    }

    #[test]
    fn pointer_commands_without_keys() {
        for input in [
            "mousemove --screen=0 1 2 click --repeat 2 1",
            "mousemove_relative -- -1 0",
            "click 1",
            "mousedown 1 mouseup 1",
            "mousemove --window %1 0 0",
            "mousemove 10 10 click 1 mousemove restore",
            "-- mousemove -w%1 -d10 0 0",
        ] {
            assert!(pointer_only(&words(input)), "{input}");
        }
        for input in [
            "keydown a",
            "mousemove 1 2 key a",
            "search --class app click 1",
            "mousemove --window key 0 0 type hi",
            "click",
            "click --repeat",
            "mousemove left 5",
        ] {
            assert!(!pointer_only(&words(input)), "{input}");
        }
    }

    #[test]
    fn session_config_home_and_command_line_precedence() {
        use doctor_core::testutil::TempTree;

        let tree = TempTree::new();
        tree.file("/etc/environment", "XDG_CONFIG_HOME=/srv/xdg-config\n")
            .file(
                "/usr/share/xsessions/regolith-x11.desktop",
                "[Desktop Entry]\nName=Regolith\nExec=regolith-session-x11-launch\n",
            )
            .file(
                "/srv/xdg-config/wayland-pipewire-idle-inhibit/config.toml",
                "idle_inhibitor = 'dbus'\n",
            )
            .file("/etc/xdg/custom.toml", "idle_inhibitor = 'wayland'\n");
        let mut cx = crate::session::fixture::context(&tree);
        let facts = Facts::gather(&cx).unwrap().unwrap();
        let model = &facts.session(Session::I3).unwrap().model;
        assert!(!wayland_only(&facts, model, &[]).unwrap());
        assert!(wayland_only(&facts, model, &words("--wayland")).unwrap());
        assert!(wayland_only(&facts, model, &words("-c /etc/xdg/custom.toml")).unwrap());
        assert!(!wayland_only(&facts, model, &words("-c /etc/xdg/custom.toml -b")).unwrap());

        tree.file("/etc/environment", "");
        cx.home = None;
        let facts = Facts::gather(&cx).unwrap().unwrap();
        let model = &facts.session(Session::I3).unwrap().model;
        assert!(wayland_only(&facts, model, &[]).unwrap());
        assert!(wayland_only(&facts, model, &words("-c relative.toml")).unwrap());
    }
}
