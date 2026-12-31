//! Keep-awake requests and the programs that issue them.

use std::collections::BTreeSet;

use doctor_core::session::{SessionModel, X11Startup, autostart};
use doctor_core::wm::lines::first_word;
use doctor_core::wm::xwayland::simple_commands;
use doctor_core::wm::{self, Config, Origin};

use super::{Facts, Judged, SESSIONS, Unit, dropin_wants, finding, join, units};
use doctor_core::fix::Proposal;
use doctor_core::{CheckError, CheckId, Evidence, FixClass, Session, Severity};

use crate::keyboard::sources::first_column;
use crate::pkg::features::{drop_criteria, split_commands, unquote_whole};
use crate::session::duplicate_autostart::{HomeUnit, home_units};
use crate::session::input_methods::marker;

mod parity;
pub(super) use parity::pwr017;

const PROXY: &str = "org.gnome.SettingsDaemon.ScreensaverProxy";
const PROXY_SERVICE: &str = "org.gnome.SettingsDaemon.ScreensaverProxy.service";
const PROXY_TARGET: &str = "org.gnome.SettingsDaemon.ScreensaverProxy.target";
const PROXY_PROGRAM: &str = "/usr/libexec/gsd-screensaver-proxy";
const AUDIO: &str = "sway-audio-idle-inhibit";
const AUDIO_PROGRAM: &str = "/usr/bin/sway-audio-idle-inhibit";

impl Facts {
    fn installed_sessions(&self) -> impl Iterator<Item = &Judged> {
        SESSIONS
            .iter()
            .filter_map(|&session| self.session(session))
            .filter(|judged| self.inputs.is_installed(judged.model.spec.package))
    }
}

struct Launch {
    origin: Origin,
    words: Vec<String>,
}

impl Launch {
    fn from_wm(out: &mut Vec<Self>, origin: &Origin, command: &str) {
        let (word, rest) = first_word(command);
        let command = if word == "--no-startup-id" {
            rest
        } else {
            command
        };
        Self::from_command(out, origin, unquote_whole(command.trim()));
    }

    fn from_command(out: &mut Vec<Self>, origin: &Origin, command: &str) {
        for words in simple_commands(command) {
            out.push(Self {
                origin: origin.clone(),
                words: wm::without_exec_prefixes(
                    &words.into_iter().map(str::to_owned).collect::<Vec<_>>(),
                )
                .to_vec(),
            });
        }
    }

    fn command(&self) -> (&str, &[String]) {
        self.words
            .split_first()
            .map_or(("", &[]), |(program, args)| (wm::base_name(program), args))
    }

    fn evidence(&self) -> Evidence {
        Evidence::file(&self.origin.path).at_line(self.origin.line)
    }
}

fn configured_launches(
    facts: &Facts,
    session: &SessionModel,
    config: &Config,
) -> Result<Vec<Launch>, CheckError> {
    let mut result = Vec::new();
    if config.session == Session::I3 {
        for exec in &config.execs {
            Launch::from_wm(&mut result, &exec.origin, &exec.command);
        }
    } else {
        for exec in &config.startup {
            Launch::from_wm(
                &mut result,
                &config.origin(exec.file, exec.line),
                &exec.command,
            );
        }
    }
    for binding in &config.bindings {
        for part in split_commands(&binding.command) {
            let Some(part) = drop_criteria(part.trim()) else {
                continue;
            };
            let (keyword, command) = first_word(part);
            if keyword.eq_ignore_ascii_case("exec") {
                Launch::from_wm(
                    &mut result,
                    &config.origin(binding.file, binding.line),
                    command,
                );
            }
        }
    }
    for item in autostart::evaluate(&facts.inputs, session)? {
        if !item.started() {
            continue;
        }
        let Some(entry) = item.winner else {
            continue;
        };
        let (Some(exec), Some(command)) = (entry.keys.get("Exec"), entry.keys.string("Exec"))
        else {
            continue;
        };
        result.push(Launch {
            origin: Origin {
                path: entry.path,
                line: exec.line,
            },
            words: wm::program_words(&command),
        });
    }
    Ok(result)
}

/// The first-column lines of the X11 login scripts the session model's
/// start-up family sources ([`X11Startup::login_scripts`]).
fn x_start_launches(facts: &Facts, out: &mut Vec<Launch>) -> Result<(), CheckError> {
    let family: X11Startup = facts.inputs.x11_startup;
    for name in family.login_scripts() {
        let Some(path) = facts.inputs.in_home(name) else {
            break;
        };
        let Some(text) = facts.fs.read_to_string(&path)? else {
            continue;
        };
        for (index, line) in text.lines().enumerate() {
            if let Some(command) = first_column(line) {
                let origin = Origin {
                    path: path.clone(),
                    line: index as u32 + 1,
                };
                Launch::from_command(out, &origin, command);
            }
        }
    }
    Ok(())
}

fn add_home_units(out: &mut Vec<Launch>, units: &[HomeUnit], exclude: Option<&str>) {
    let mut seen = BTreeSet::new();
    for unit in units {
        if exclude == Some(unit.name.as_str()) || !seen.insert(&unit.name) {
            continue;
        }
        out.push(Launch {
            origin: Origin {
                path: unit.path.clone(),
                line: unit.exec.line,
            },
            words: wm::without_exec_prefixes(&unit.exec.words).to_vec(),
        });
    }
}

fn report(
    id: CheckId,
    session: Session,
    kind: &str,
    severity: Severity,
    evidence: impl IntoIterator<Item = Evidence>,
    message: &str,
    advice: &str,
) -> Proposal {
    let mut sources = vec![Evidence::default()];
    sources.extend(evidence);
    sources.push(Evidence::default().with_note(format!("Session: {session}")));
    Proposal::manual(finding(
        id,
        severity,
        session,
        kind,
        message.to_owned(),
        sources,
        FixClass::ReportOnly,
        advice,
    ))
}

#[derive(Debug, Default, PartialEq, Eq)]
struct Xset {
    disables_dpms: bool,
    undone: bool,
}

fn timeout(word: &str) -> bool {
    word.parse::<u32>().is_ok()
}

fn skip_numbers(mut args: &[String], limit: usize) -> &[String] {
    for _ in 0..limit {
        match args.split_first() {
            Some((number, rest)) if timeout(number) => args = rest,
            _ => break,
        }
    }
    args
}

fn xset(mut args: &[String]) -> Xset {
    let mut result = Xset::default();
    while let Some((arg, rest)) = args.split_first() {
        args = rest;
        let next = args.first().map(String::as_str);
        match arg.as_str() {
            "-dpms" => result.disables_dpms = true,
            "s" => match next {
                Some("on" | "expose" | "noexpose") => {
                    result.undone = true;
                    args = &args[1..];
                }
                Some("off" | "blank" | "noblank" | "activate" | "reset") => args = &args[1..],
                Some(word) if timeout(word) => {
                    result.undone = true;
                    args = skip_numbers(args, 2);
                }
                _ => {}
            },
            "dpms" => match next {
                Some("force") => args = args.get(2..).unwrap_or_default(),
                Some(word) if timeout(word) => {
                    result.undone = true;
                    args = skip_numbers(args, 3);
                }
                _ => {}
            },
            "-display" | "fp" | "+fp" | "fp+" | "-fp" | "fp-" => {
                args = args.get(1..).unwrap_or_default();
            }
            "led" | "-led" if next == Some("named") => args = args.get(2..).unwrap_or_default(),
            "q" | "-q" | "-version" => break,
            _ => {}
        }
    }
    result
}

fn xset_kinds(flags: &Xset, session: Session) -> [bool; 3] {
    [
        session == Session::I3 && flags.disables_dpms,
        session == Session::I3 && flags.undone,
        session == Session::Sway && (flags.disables_dpms || flags.undone),
    ]
}

pub(super) fn pwr014(facts: &Facts) -> Result<Vec<Proposal>, CheckError> {
    let mut out = Vec::new();
    let world = wm::World::read(&facts.fs, facts.home.as_deref());
    for judged in facts.installed_sessions() {
        let session = judged.info.session;
        if session == Session::Sway && facts.powerd_problem()?.is_some() {
            continue;
        }
        let config = world.config(&facts.fs, session);
        let mut launches = configured_launches(facts, &judged.model, &config)?;
        if session == Session::I3 {
            x_start_launches(facts, &mut launches)?;
        }
        let mut seen = BTreeSet::new();
        for launch in &launches {
            let ("xset", args) = launch.command() else {
                continue;
            };
            let kinds = [
                (
                    "dpms-disabled",
                    Severity::Warning,
                    "xset disables DPMS, so Flashback refuses the power plugin's display power requests.",
                ),
                (
                    "undone",
                    Severity::Info,
                    "Flashback restores its screen-saver settings every 600 seconds and clears DPMS timeouts at display power transitions.",
                ),
                (
                    "no-effect",
                    Severity::Info,
                    "xset reaches Xwayland only. Powerd's swayidle controls native output power.",
                ),
            ];
            for ((kind, severity, message), applies) in
                kinds.into_iter().zip(xset_kinds(&xset(args), session))
            {
                if applies && seen.insert((&launch.origin.path, launch.origin.line, kind)) {
                    out.push(report(
                        super::XsetIdle::ID, session, kind, severity, [launch.evidence()], message,
                        "Set org.gnome.desktop.session idle-delay and the keys under org.gnome.settings-daemon.plugins.power.",
                    ));
                }
            }
        }
    }
    Ok(out)
}

struct ProxyProblem {
    kind: &'static str,
    evidence: Vec<Evidence>,
}

fn proxy_problem(facts: &Facts, judged: &Judged) -> Result<Option<ProxyProblem>, CheckError> {
    let fs = &facts.fs;
    let home = facts.home.as_deref();
    match facts.usable(PROXY_SERVICE)? {
        Err(problem) => {
            let mut evidence = vec![problem.evidence(PROXY_SERVICE)];
            if !fs.exists(PROXY_PROGRAM)? {
                evidence
                    .push(Evidence::file(PROXY_PROGRAM).with_note("Proxy executable is missing"));
            }
            return Ok(Some(ProxyProblem {
                kind: "service",
                evidence,
            }));
        }
        Ok(service) if !fs.exists(PROXY_PROGRAM)? => {
            return Ok(Some(ProxyProblem {
                kind: "service",
                evidence: vec![
                    Evidence::file(service.path).at_line(service.exec.line),
                    Evidence::file(PROXY_PROGRAM).with_note("Proxy executable is missing"),
                ],
            }));
        }
        Ok(_) => {}
    }

    let problem = match units::find(fs, home, PROXY_TARGET)? {
        Unit::Absent => Some(
            Evidence::file(join(units::PACKAGE_DIR, PROXY_TARGET))
                .with_note("Proxy target is absent"),
        ),
        Unit::Masked(path) => Some(Evidence::file(path).with_note("Proxy target is masked")),
        Unit::Real { .. } => None,
    };
    if let Some(evidence) = problem {
        return Ok(Some(ProxyProblem {
            kind: "target",
            evidence: vec![evidence],
        }));
    }

    let folder = format!("gnome-session@{}.target.d", judged.model.spec.name);
    let wants = dropin_wants(fs, home, &folder, PROXY_TARGET)?;
    if wants.origin.is_none() {
        let mut evidence =
            vec![
                Evidence::file(join(units::PACKAGE_DIR, &folder)).with_note(format!(
                    "Session target drop-ins have no effective Wants={PROXY_TARGET}"
                )),
            ];
        let mut seen = BTreeSet::new();
        for source in wants.sources {
            if let Some((dir, _)) = source
                .path
                .as_deref()
                .and_then(|path| path.rsplit_once('/'))
            {
                if seen.insert(dir.to_owned()) {
                    evidence.push(Evidence::file(dir));
                }
            }
            evidence.push(source);
        }
        return Ok(Some(ProxyProblem {
            kind: "not-wanted",
            evidence,
        }));
    }
    if !judged.info.requires(PROXY) {
        return Ok(Some(ProxyProblem {
            kind: "not-wanted",
            evidence: vec![
                Evidence::file(judged.info.session_file)
                    .with_note(format!("RequiredComponents does not include {PROXY}")),
            ],
        }));
    }
    Ok(None)
}

pub(super) fn pwr015(facts: &Facts) -> Result<Vec<Proposal>, CheckError> {
    let mut out = Vec::new();
    for judged in facts.installed_sessions() {
        let session = judged.info.session;
        let has_owner = match session {
            Session::I3 => {
                facts.fs.exists("/usr/bin/gnome-session")?
                    && facts.fs.exists("/usr/bin/gnome-flashback")?
            }
            Session::Sway => facts.powerd_problem()?.is_none(),
            Session::Gnome => false,
        };
        if !has_owner {
            continue;
        }
        if let Some(problem) = proxy_problem(facts, judged)? {
            let message = if session == Session::Sway {
                "org.freedesktop.ScreenSaver keep-awake requests fail. Clients using sway's idle-inhibit protocol are unaffected."
            } else {
                "org.freedesktop.ScreenSaver keep-awake requests fail in the X11 session."
            };
            let advice = if facts.inputs.system == doctor_core::installed::PackageSystem::Dpkg {
                "Restore the screensaver proxy and its session activation. The gnome-settings-daemon units ship in gnome-settings-daemon-common."
            } else {
                "Restore the screensaver proxy and its session activation from gnome-settings-daemon."
            };
            out.push(report(
                super::ScreensaverProxy::ID,
                session,
                problem.kind,
                Severity::Warning,
                problem.evidence,
                message,
                advice,
            ));
        }
    }
    Ok(out)
}

#[derive(Debug, PartialEq, Eq)]
enum AudioArgs {
    Default,
    IgnoreSourceOutputs,
    Quiet,
}

fn audio_args(mut args: &[String]) -> AudioArgs {
    let mut mode = AudioArgs::Default;
    while let Some((arg, rest)) = args.split_first() {
        match arg.as_str() {
            "--ignore-source-outputs" if !rest.is_empty() => {
                mode = AudioArgs::IgnoreSourceOutputs;
                args = &rest[1..];
            }
            // The four status printers and every unrecognised argument
            // exit without starting the idle inhibitor.
            _ => return AudioArgs::Quiet,
        }
    }
    mode
}

pub(super) fn pwr016(facts: &Facts) -> Result<Vec<Proposal>, CheckError> {
    use crate::audio::units::{INHIBITOR, read_inhibitor};

    let mut out = Vec::new();
    if !facts.inputs.is_installed(AUDIO) || facts.installed_sessions().next().is_none() {
        return Ok(out);
    }
    let markerless = marker(&facts.fs, AUDIO_PROGRAM, b"org.gnome.SessionManager")? == Some(false);
    let packaged = read_inhibitor(&facts.fs, facts.home.as_deref())?;
    let home = home_units(&facts.inputs)?;
    let world = wm::World::read(&facts.fs, facts.home.as_deref());
    for judged in facts.installed_sessions() {
        let session = judged.info.session;
        let runs = packaged.inhibitor_accepts(judged.model.spec.name);
        let config = world.config(&facts.fs, session);
        let mut launches = configured_launches(facts, &judged.model, &config)?;
        add_home_units(&mut launches, &home, Some(INHIBITOR));
        for launch in launches {
            let (AUDIO, args) = launch.command() else {
                continue;
            };
            let (kind, severity, message) = match audio_args(args) {
                AudioArgs::Quiet => continue,
                _ if session == Session::I3 && markerless => (
                    "no-effect",
                    Severity::Info,
                    "This sway-audio-idle-inhibit build takes a logind idle lock, which the i3 session never reads.",
                ),
                AudioArgs::IgnoreSourceOutputs if runs => (
                    "options-defeated",
                    Severity::Warning,
                    "The packaged sway-audio-idle-inhibit already inhibits for the source outputs this copy excludes.",
                ),
                AudioArgs::Default if runs => (
                    "duplicate",
                    Severity::Info,
                    "The packaged sway-audio-idle-inhibit already starts for this session.",
                ),
                _ => continue,
            };
            let mut evidence = vec![launch.evidence()];
            if kind == "no-effect" {
                evidence.push(
                    Evidence::file(AUDIO_PROGRAM).with_note("org.gnome.SessionManager is absent"),
                );
            } else if let Unit::Real { path, .. } = &packaged.unit {
                evidence.push(Evidence::file(path).with_note("Packaged inhibitor activation"));
            }
            out.push(report(super::AudioInhibitorCopy::ID, session, kind, severity, evidence, message,
                "Review the user's launch of sway-audio-idle-inhibit and keep one inhibitor that works in this session."));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use doctor_core::testutil::TempTree;
    use doctor_core::{Check, RootFs};

    #[test]
    fn xset_classes_in_each_session() {
        for input in [
            "s on",
            "s expose",
            "s noexpose",
            "s 600",
            "s 600 0",
            "dpms 600",
            "dpms 100 200",
            "dpms 100 200 300",
            "r rate 200 30 s on",
        ] {
            let flags = xset(&wm::program_words(input));
            assert_eq!(
                xset_kinds(&flags, Session::I3),
                [false, true, false],
                "{input}"
            );
            assert_eq!(
                xset_kinds(&flags, Session::Sway),
                [false, false, true],
                "{input}"
            );
        }
        for input in [
            "s off",
            "s blank",
            "s noblank",
            "s activate",
            "s reset",
            "dpms force off",
            "s default",
            "dpms",
            "led named -dpms",
            "-led named s",
            "+dpms",
            "m 2 3",
            "r rate 200 30",
            "",
            "odd",
        ] {
            let flags = xset(&wm::program_words(input));
            for session in SESSIONS {
                assert_eq!(xset_kinds(&flags, *session), [false; 3], "{input}");
            }
        }
        let flags = xset(&wm::program_words("r rate 200 30 -dpms s on"));
        assert_eq!(xset_kinds(&flags, Session::I3), [true, true, false]);
        assert_eq!(xset_kinds(&flags, Session::Sway), [false, false, true]);
    }

    #[test]
    fn quoted_window_manager_command_chain() {
        let origin = Origin {
            path: "/etc/regolith/i3/config".into(),
            line: 1,
        };
        let mut launches = Vec::new();
        Launch::from_wm(
            &mut launches,
            &origin,
            "--no-startup-id \"xset s off && xset -dpms\"",
        );
        assert_eq!(launches.len(), 2);
        assert_eq!(launches[0].command().0, "xset");
        assert_eq!(xset(launches[0].command().1), Xset::default());
        assert!(xset(launches[1].command().1).disables_dpms);
    }

    #[test]
    fn ordered_proxy_reasons_and_dropins() {
        let tree = TempTree::new();
        tree.file("/var/lib/dpkg/status",
            "Package: regolith-session-flashback\nStatus: install ok installed\nVersion: 1.3.1\nArchitecture: amd64\n\n")
            .file("/usr/share/xsessions/regolith-x11.desktop",
                "[Desktop Entry]\nName=Regolith\nExec=regolith-session-x11-launch\n")
            .file("/usr/bin/gnome-session", "")
            .file("/usr/bin/gnome-flashback", "");
        let cx = crate::session::fixture::context(&tree);
        let check = || {
            super::super::ScreensaverProxy
                .run(&cx)
                .unwrap()
                .into_iter()
                .map(|finding| finding.evidence[0].note.clone().unwrap())
                .collect::<Vec<_>>()
        };
        let service = join(units::PACKAGE_DIR, PROXY_SERVICE);
        let target = join(units::PACKAGE_DIR, PROXY_TARGET);
        let config = join(units::PACKAGE_DIR, super::super::X11_DROPINS);
        let wants = format!("[Unit]\nWants={PROXY_TARGET}\n");
        assert_eq!(check(), ["service"]);
        tree.file(&service, format!("[Service]\nExecStart={PROXY_PROGRAM}\n"));
        assert_eq!(check(), ["service"]);
        tree.file(PROXY_PROGRAM, "");
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(
            tree.path(PROXY_PROGRAM),
            std::fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        assert_eq!(check(), ["target"]);
        tree.file(&target, "[Unit]\n");
        assert_eq!(check(), ["not-wanted"]);
        tree.file(
            "/usr/share/gnome-session/sessions/regolith-x11.session",
            format!("[GNOME Session]\nRequiredComponents={PROXY};\n"),
        )
        .file(&join(&config, "20-proxy.conf"), &wants);
        assert!(check().is_empty());

        let local = join("/etc/systemd/user", super::super::X11_DROPINS);
        tree.link(&join(&local, "20-proxy.conf"), "/dev/null");
        assert_eq!(check(), ["not-wanted"]);
        tree.file(&join(&local, "30-proxy.conf"), &wants)
            .file(&join(&config, "40-reset.conf"), "[Unit]\nWants=\n");
        assert_eq!(check(), ["not-wanted"]);
        tree.file(&join(&config, "50-proxy.conf"), &wants);
        assert!(check().is_empty());
    }

    #[test]
    fn audio_marker_activation_and_each_user_unit() {
        use crate::audio::units::{INHIBITOR, read_inhibitor};

        let tree = TempTree::new();
        let fs = RootFs::new(tree.root()).unwrap();
        assert_eq!(
            marker(&fs, AUDIO_PROGRAM, b"org.gnome.SessionManager").unwrap(),
            None
        );
        tree.file(AUDIO_PROGRAM, "org.freedesktop.login1");
        assert_eq!(
            marker(&fs, AUDIO_PROGRAM, b"org.gnome.SessionManager").unwrap(),
            Some(false)
        );
        tree.file(AUDIO_PROGRAM, "org.gnome.SessionManager");
        assert_eq!(
            marker(&fs, AUDIO_PROGRAM, b"org.gnome.SessionManager").unwrap(),
            Some(true)
        );

        let home = "/home/user";
        let dir = join(home, ".config/systemd/user");
        let linked = join(&dir, "graphical-session.target.wants");
        let path = join(&dir, INHIBITOR);
        tree.file(
            &path,
            "[Unit]\nConditionEnvironment=XDG_SESSION_DESKTOP=regolith-x11\n",
        )
        .link(&join(&linked, INHIBITOR), &path);
        let activation = read_inhibitor(&fs, Some(home)).unwrap();
        assert!(activation.inhibitor_accepts("regolith-x11"));
        assert!(!activation.inhibitor_accepts("regolith-wayland"));

        let units: Vec<_> = [INHIBITOR, "a.service", "b.service", "b.service"]
            .into_iter()
            .map(|name| HomeUnit {
                name: name.to_owned(),
                link: join(&linked, name),
                path: join(&dir, name),
                exec: units::exec_start(&format!("[Service]\nExecStart={AUDIO_PROGRAM}\n"))
                    .unwrap(),
            })
            .collect();
        let mut launches = Vec::new();
        add_home_units(&mut launches, &units, Some(INHIBITOR));
        assert_eq!(launches.len(), 2);
        assert!(launches.iter().all(|launch| launch.command().0 == AUDIO));
    }

    #[test]
    fn audio_cli_ignores_non_locking_invocations() {
        assert_eq!(audio_args(&[]), AudioArgs::Default);
        assert_eq!(
            audio_args(&wm::program_words(
                "--ignore-source-outputs \"first second\""
            )),
            AudioArgs::IgnoreSourceOutputs
        );
        for input in [
            "--dry-print-both",
            "--dry-print-both-waybar",
            "--dry-print-sink",
            "--dry-print-source",
            "--bogus",
            "--ignore-source-outputs",
            "--ignore-source-outputs name --bogus",
        ] {
            assert_eq!(
                audio_args(&wm::program_words(input)),
                AudioArgs::Quiet,
                "{input}"
            );
        }
    }
}
