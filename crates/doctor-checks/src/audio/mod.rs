//! Audio diagnoses from installed session files and user units.

mod client;
mod model;
pub(crate) mod units;

use std::collections::BTreeMap;
use std::path::Path;

use doctor_core::fix::{Command, Edit, FileEdit, Proposal, Repair};
use doctor_core::installed::{self, PackageSystem};
use doctor_core::registry::CheckRun;
use doctor_core::session::autostart;
use doctor_core::session::env::Scope;
use doctor_core::version::Version;
use doctor_core::wm::{base_name, program_words};
use doctor_core::{
    Area, Check, CheckError, CheckId, CheckInfo, Context, Evidence, FileKind, Finding, FixClass,
    Judged, Session, Severity, dpkg, rpmdb,
};

use crate::desktop::Desktop;
use crate::power::units::{self as user_units, Unit, command_words};
use crate::session::Grouped;

use self::client::{Assignment, Route};
use self::model::Audio;
use self::units::{INHIBITOR, Server, Stack};

const BOTH: &[Session] = &[Session::I3, Session::Sway];
const STALE: &str = "/etc/systemd/user/default.target.wants/sway-audio-idle-inhibit.service";
const GNOME_SESSION: &str = "/usr/bin/gnome-session";

#[derive(Clone, Copy, PartialEq, Eq)]
enum AudioCheck {
    Outage = 1,
    Duplicate,
    PipeWire,
    Routing,
    Greeter,
}

pub(super) fn checks() -> Vec<Box<dyn Check>> {
    use AudioCheck::*;
    [Outage, Duplicate, PipeWire, Routing, Greeter]
        .into_iter()
        .map(|check| Box::new(check) as Box<dyn Check>)
        .collect()
}

impl AudioCheck {
    fn id(self) -> CheckId {
        CheckId::new(Area::Aud, self as u16)
    }

    fn evaluate(self, cx: &Context, run: &mut CheckRun) -> Result<Vec<Proposal>, CheckError> {
        if self == Self::Greeter && !stale_link(cx)? {
            return Ok(Vec::new());
        }
        let audio = run.model(|| Audio::read(cx))?;
        if self == Self::Greeter {
            return Ok(vec![greeter(audio)?]);
        }
        audio.load_stack()?;
        let Some(stack) = &audio.stack else {
            return Ok(Vec::new());
        };
        match self {
            Self::Outage if !stack.pulse_usable() => {
                audio.load_consumers(cx)?;
                Ok(outage(audio).into_iter().collect())
            }
            Self::Duplicate => duplicate(cx, audio),
            Self::PipeWire
                if stack.servers[0].usable()
                    && (!stack.core_usable() || !stack.manager_usable()) =>
            {
                audio.load_consumers(cx)?;
                Ok(vec![pipewire(audio)])
            }
            Self::Routing => {
                audio.load_consumers(cx)?;
                audio.load_session_models()?;
                routing(audio)
            }
            _ => Ok(Vec::new()),
        }
    }
}

impl Check for AudioCheck {
    fn info(&self) -> CheckInfo {
        let (title, fix_class) = match self {
            Self::Outage => ("No usable PulseAudio-protocol server", FixClass::Guided),
            Self::Duplicate => (
                "A second audio server is started by user configuration",
                FixClass::Guided,
            ),
            Self::PipeWire => (
                "PipeWire-Pulse has no usable core or session manager",
                FixClass::Guided,
            ),
            Self::Routing => (
                "PulseAudio clients are redirected away from the local server",
                FixClass::Auto,
            ),
            Self::Greeter => (
                "An old audio inhibitor link starts in the greeter",
                FixClass::Guided,
            ),
        };
        CheckInfo {
            id: self.id(),
            title,
            sessions: BOTH,
            fix_class,
        }
    }

    fn run(&self, cx: &Context) -> Result<Vec<Finding>, CheckError> {
        Ok(self.judge_in(cx, &mut CheckRun::default())?.findings)
    }

    fn judge_in(&self, cx: &Context, run: &mut CheckRun) -> Result<Judged, CheckError> {
        Ok(Judged {
            findings: self
                .evaluate(cx, run)?
                .into_iter()
                .map(|p| p.finding)
                .collect(),
            unjudged: Vec::new(),
        })
    }

    fn fixes(&self, cx: &Context) -> Result<Vec<Proposal>, CheckError> {
        self.evaluate(cx, &mut CheckRun::default())
    }

    fn fixes_in(&self, cx: &Context, run: &mut CheckRun) -> Result<Vec<Proposal>, CheckError> {
        self.evaluate(cx, run)
    }

    fn has_file_fixes(&self) -> bool {
        *self == Self::Routing
    }

    fn has_commands(&self) -> bool {
        *self != Self::Routing
    }
}

fn guided(finding: Finding, command: String) -> Proposal {
    Proposal {
        finding: finding.with_fix(FixClass::Guided, format!("Run `{command}`.")),
        repair: Repair::Command(Command {
            command,
            undo: None,
        }),
    }
}

fn outage(audio: &Audio) -> Option<Proposal> {
    let stack = audio.stack.as_ref()?;
    let table = audio.consumers.as_ref()?;
    let mut affected = Vec::new();
    let mut impacts = Vec::new();
    for (session, consumers) in &table.sessions {
        let mut broken = Vec::new();
        let mut working = Vec::new();
        for &consumer in consumers {
            match table.backends.select(consumer, false) {
                Some(backend) => {
                    working.push(format!("{} through {}", consumer.name(), backend.name()))
                }
                None => broken.push(consumer.broken()),
            }
        }
        if !broken.is_empty() {
            affected.push(*session);
            impacts.push(format!("{session}: {} fail.", broken.join(", ")));
        }
        if !working.is_empty() {
            impacts.push(format!("{session}: {} keep working.", working.join(", ")));
        }
    }
    if affected.is_empty() {
        return None;
    }
    let mut finding = Finding::new(
        AudioCheck::Outage.id(),
        Severity::Error,
        format!(
            "Neither PipeWire-Pulse nor PulseAudio can start. {}",
            impacts.join(" ")
        ),
    )
    .with_sessions(&affected);
    let mut command = None;
    for server in &stack.servers {
        let evidence = server.evidence(&audio.first_dir);
        if let Some(repair) = server.command(audio.user_dir.as_deref()) {
            command.get_or_insert(repair);
        } else {
            let package = server.kind.package(audio.inputs.system);
            let advice = match server.socket.unit {
                Unit::Absent => format!("Install {package} to provide {}.", server.socket.name),
                _ => format!(
                    "Ask the administrator to review the {} mask ({package}).",
                    server.socket.name
                ),
            };
            finding = finding.with_fix(FixClass::ReportOnly, advice);
        }
        finding = finding.with_evidence(evidence);
    }
    Some(match command {
        Some(command) => guided(finding, command),
        None => Proposal::manual(finding),
    })
}

fn duplicate(cx: &Context, audio: &mut Audio) -> Result<Vec<Proposal>, CheckError> {
    let mut proposals = Vec::new();
    let stack = audio.stack.as_ref().expect("audio stack loaded");
    if let Some(link) = stack.servers[0].starting_link() {
        let link = link.to_owned();
        audio.load_session_models()?;
        proposals.extend(duplicate_launches(cx, audio, &link)?);
    }
    if let Some(dir) = &audio.user_dir {
        let stack = audio.stack.as_ref().expect("audio stack loaded");
        let sessions = audio.sessions();
        for (extra, other) in [(0, 1), (1, 0)] {
            let server = &stack.servers[extra];
            let user_links = [&server.socket, &server.service]
                .into_iter()
                .filter_map(|unit| unit.user_link(dir).map(|link| (unit, link)));
            let mut user_links = user_links.peekable();
            if server.socket.real() && user_links.peek().is_some() {
                let other = Server::read(&cx.fs, None, stack.servers[other].kind)?;
                if let Some(link) = other.starting_link() {
                    for (unit, user_link) in user_links {
                        let finding = duplicate_finding(
                            &sessions,
                            &other,
                            link,
                            Evidence::file(user_link)
                                .with_note(format!("this user link enables {}", unit.name)),
                            format!(
                                "The user enables {} next to {}.",
                                server.kind.name(),
                                other.kind.name()
                            ),
                        );
                        proposals.push(guided(
                            finding,
                            format!("systemctl --user disable {}", unit.name),
                        ));
                    }
                }
            }
        }
    }
    Ok(proposals)
}

fn duplicate_finding(
    sessions: &[Session],
    other: &Server,
    link: &str,
    cause: Evidence,
    message: String,
) -> Finding {
    Finding::new(AudioCheck::Duplicate.id(), Severity::Warning, message)
        .with_sessions(sessions)
        .with_evidence(cause)
        .with_evidence(
            Evidence::file(link).with_note(format!("this link starts {}", other.kind.name())),
        )
}

fn duplicate_launches(
    cx: &Context,
    audio: &Audio,
    link: &str,
) -> Result<Vec<Proposal>, CheckError> {
    let models = audio.models.as_deref().expect("session models loaded");
    let primary = &audio.stack.as_ref().expect("audio stack loaded").servers[0];
    let mut causes = Grouped::new();
    let mut desktop = Desktop::load(cx)?;
    for model in models {
        let session = model.spec.session;
        for exec in &desktop.wm(session)?.execs {
            if starts_pulseaudio(&program_words(&exec.command)) {
                causes.add(
                    (exec.place.path.clone(), exec.place.line),
                    session,
                    "window manager command",
                );
            }
        }
        for item in autostart::evaluate(&audio.inputs, model)?
            .into_iter()
            .filter(|i| i.started())
        {
            if let Some(entry) = item.winner {
                if let Some(exec) = entry.keys.get("Exec") {
                    if entry
                        .program()
                        .as_deref()
                        .is_some_and(|word| base_name(word) == "pulseaudio")
                        && starts_pulseaudio(&command_words(&exec.value))
                    {
                        causes.add((entry.path, exec.line), session, "autostart entry");
                    }
                }
            }
        }
    }
    causes
        .into_iter()
        .map(|((path, line), sessions, kind)| {
            let user = in_home(cx, &path)?;
            let finding = duplicate_finding(
                &sessions,
                primary,
                link,
                Evidence::file(&path)
                    .at_line(line)
                    .with_note(format!("this {kind} starts a PulseAudio daemon")),
                "A PulseAudio daemon is started alongside PipeWire-Pulse.".to_owned(),
            );
            let advice = format!("Remove the PulseAudio startup at {path}:{line}.");
            let class = if user {
                FixClass::Guided
            } else {
                FixClass::ReportOnly
            };
            Ok(Proposal::manual(finding.with_fix(class, advice)))
        })
        .collect()
}

fn starts_pulseaudio(words: &[String]) -> bool {
    match words {
        [program, args @ ..] if base_name(program) == "pulseaudio" => match args {
            [] => true,
            [arg] => matches!(
                arg.as_str(),
                "--start" | "-D" | "--daemonize" | "--daemonize=yes"
            ),
            _ => false,
        },
        _ => false,
    }
}

fn pipewire(audio: &Audio) -> Proposal {
    let stack = audio.stack.as_ref().expect("audio stack loaded");
    let table = audio.consumers.as_ref().expect("consumers loaded");
    let mut problems = Vec::new();
    let mut impacts = vec!["Settings and mixer programs show Dummy Output.".to_owned()];
    for (session, consumers) in &table.sessions {
        if *session == Session::Sway {
            impacts.push("Screen sharing fails in sway.".to_owned());
        }
        for &consumer in consumers.iter().filter(|c| c.has_wpctl_path()) {
            impacts.push(format!(
                "The {} wpctl path fails in {session}.",
                consumer.name()
            ));
        }
    }
    if !stack.core_usable() {
        problems.extend(
            stack
                .core
                .iter()
                .filter(|unit| !unit.real())
                .map(|unit| (unit, "pipewire")),
        );
    }
    if !stack.manager_usable() {
        problems.extend(
            stack
                .managers
                .iter()
                .zip(["wireplumber", "pipewire-media-session"]),
        );
    }
    let names: Vec<_> = problems.iter().map(|(unit, _)| unit.name).collect();
    let mut finding = Finding::new(
        AudioCheck::PipeWire.id(),
        Severity::Error,
        format!(
            "PipeWire-Pulse starts, but {} cannot run. {}",
            names.join(", "),
            impacts.join(" ")
        ),
    )
    .with_sessions(&audio.sessions());
    let mut command = None;
    for (unit, package) in problems {
        if let Some(evidence) = unit
            .evidence(&audio.first_dir)
            .or_else(|| unit.wants.as_ref().err().cloned())
        {
            finding = finding.with_evidence(evidence);
        }
        if let Some(unmask) = unit.unmask(audio.user_dir.as_deref()) {
            command.get_or_insert(unmask);
        } else if unit.real() {
            command.get_or_insert_with(|| unit.enable());
        } else {
            let advice = match unit.unit {
                Unit::Absent => format!("Install {package} to provide {}.", unit.name),
                _ => format!(
                    "Ask the administrator to review the {} mask ({package}).",
                    unit.name
                ),
            };
            finding = finding.with_fix(FixClass::ReportOnly, advice);
        }
    }
    match command {
        Some(command) => guided(finding, command),
        None => Proposal::manual(finding),
    }
}

fn routing(audio: &Audio) -> Result<Vec<Proposal>, CheckError> {
    let stack = audio.stack.as_ref().expect("audio stack loaded");
    let table = audio.consumers.as_ref().expect("consumers loaded");
    let models = audio.models.as_deref().expect("session models loaded");
    let fs = &audio.inputs.fs;
    let listening = listening_paths(audio, stack);
    let machine = fs.read_to_string("/etc/machine-id")?;
    let mut causes = BTreeMap::new();
    for ((session, consumers), model) in table.sessions.iter().zip(models) {
        for scope in [Scope::Session, Scope::WindowManager] {
            let affected: Vec<_> = consumers
                .iter()
                .copied()
                .filter(|&consumer| {
                    consumer.scope() == scope && table.backends.redirected(consumer)
                })
                .map(|consumer| consumer.name())
                .collect();
            if affected.is_empty() {
                continue;
            }
            let Some(assignment) =
                client::assignment(fs, audio.inputs.home.as_deref(), model.env.scope(scope))
            else {
                continue;
            };
            let route = client::route(
                &assignment.value,
                machine.as_deref().map(str::trim),
                &listening,
            );
            let (severity, note) = match route {
                Route::Local => continue,
                Route::Remote => (
                    Severity::Info,
                    "points outside the local PulseAudio-protocol servers",
                ),
                Route::Unreachable => (
                    Severity::Warning,
                    "does not reach a usable local PulseAudio-protocol server",
                ),
            };
            let cause = causes
                .entry((assignment.path.clone(), assignment.line))
                .or_insert_with(|| {
                    (
                        assignment,
                        severity,
                        note,
                        BTreeMap::<Session, Vec<&str>>::new(),
                    )
                });
            cause.3.entry(*session).or_default().extend(affected);
        }
    }
    let endpoints = stack
        .servers
        .iter()
        .map(|s| s.socket.name)
        .collect::<Vec<_>>()
        .join(", ");
    causes
        .into_values()
        .map(|(assignment, severity, note, affected)| {
            let impacts: Vec<_> = affected
                .iter()
                .map(|(session, consumers)| format!("{session}: {}", consumers.join(", ")))
                .collect();
            let finding = Finding::new(
                AudioCheck::Routing.id(),
                severity,
                format!(
                    "{} {note} ({endpoints}). Affected clients: {}.",
                    assignment.name,
                    impacts.join("; ")
                ),
            )
            .with_sessions(&affected.keys().copied().collect::<Vec<_>>())
            .with_evidence(
                Evidence::file(&assignment.path)
                    .at_line(assignment.line)
                    .with_note(format!("{} = {} {note}", assignment.name, assignment.value,)),
            );
            redirect_fix(audio, assignment, finding)
        })
        .collect()
}

fn listening_paths(audio: &Audio, stack: &Stack) -> Vec<String> {
    let Some(uid) = audio.inputs.user_uid else {
        return Vec::new();
    };
    let runtime = format!("/run/user/{uid}");
    stack
        .servers
        .iter()
        .flat_map(|server| server.listening_paths(&runtime))
        .collect()
}

fn redirect_fix(
    audio: &Audio,
    assignment: Assignment,
    finding: Finding,
) -> Result<Proposal, CheckError> {
    let fs = &audio.inputs.fs;
    let path = &assignment.path;
    let line = assignment.line;
    let advice = format!(
        "Remove the {} assignment at {path}:{line}.",
        assignment.name
    );
    if let Some(home) = audio.inputs.home.as_deref() {
        if file_in_home(fs, home, path)? {
            if let Some(bytes) = fs.read(path)? {
                if let Some((start, text)) = bytes
                    .split_inclusive(|&byte| byte == b'\n')
                    .scan(0, |offset, text| {
                        let start = *offset;
                        *offset += text.len();
                        Some((start, text))
                    })
                    .nth(line as usize - 1)
                {
                    return Ok(Proposal {
                        finding: finding.with_fix(FixClass::Auto, advice),
                        repair: Repair::Edits(vec![FileEdit {
                            path: assignment.path,
                            edit: Edit::Splice {
                                range: start..start + text.len(),
                                expect: text.to_vec(),
                                with: Vec::new(),
                            },
                        }]),
                    });
                }
            }
        }
    }
    Ok(Proposal::manual(
        finding.with_fix(FixClass::ReportOnly, advice),
    ))
}

fn in_home(cx: &Context, path: &str) -> Result<bool, CheckError> {
    match cx.home.as_deref().and_then(Path::to_str) {
        Some(home) => file_in_home(&cx.fs, home, path),
        None => Ok(false),
    }
}

fn file_in_home(fs: &doctor_core::RootFs, home: &str, path: &str) -> Result<bool, CheckError> {
    if !Path::new(path).starts_with(home) {
        return Ok(false);
    }
    Ok(match (fs.canonical(home)?, fs.canonical(path)?) {
        (Some(home), Some(file)) => file != home && file.starts_with(home),
        _ => false,
    })
}

fn stale_link(cx: &Context) -> Result<bool, CheckError> {
    let fs = &cx.fs;
    if !fs.is_link(STALE)? {
        return Ok(false);
    }
    let Ok(Some(target)) = fs.canonical(STALE) else {
        return Ok(false);
    };
    Ok(target.file_name().is_some_and(|name| name == INHIBITOR)
        && fs.kind(&target)? == FileKind::File
        && !matches!(user_units::find(fs, None, INHIBITOR)?, Unit::Masked(_)))
}

fn greeter(audio: &Audio) -> Result<Proposal, CheckError> {
    let version = gnome_session_version(audio)?;
    let severity = if version.as_ref().is_some_and(|(_, _, fatal, _)| *fatal) {
        Severity::Error
    } else {
        Severity::Warning
    };
    let detail = match &version {
        Some((name, version, true, _)) => format!(
            "{name} {version} aborts the greeter login when graphical-session.target is active."
        ),
        Some((name, version, false, _)) => {
            format!("{name} {version} predates the greeter login failure.")
        }
        None => "No installed gnome-session package owns the greeter program.".to_owned(),
    };
    let mut finding = Finding::new(
        AudioCheck::Greeter.id(), severity,
        format!("A leftover {INHIBITOR} link can activate graphical-session.target in the greeter. {detail}"),
    )
    .with_sessions(BOTH)
    .with_evidence(Evidence::file(STALE).with_note("the old default.target link starts the audio idle inhibitor"));
    if let Some((_, _, _, evidence)) = version {
        finding = finding.with_evidence(evidence);
    }
    Ok(guided(finding, format!("sudo rm {STALE}")))
}

type GnomeVersion = (&'static str, String, bool, Evidence);

fn gnome_session_version(audio: &Audio) -> Result<Option<GnomeVersion>, CheckError> {
    let fs = &audio.inputs.fs;
    match audio.inputs.system {
        PackageSystem::Dpkg => {
            let threshold = Version::parse("50.0").expect("valid dpkg version");
            for package in &audio.inputs.packages {
                if package.name == "gnome-session-bin"
                    && package.is_installed()
                    && dpkg::read_file_list(fs, package)?
                        .is_some_and(|files| files.iter().any(|f| f == GNOME_SESSION))
                {
                    if let Some(version) = package.parsed_version() {
                        let evidence = Evidence::file(dpkg::STATUS)
                            .at_line(package.line)
                            .with_note(format!("gnome-session-bin records version {version}"));
                        return Ok(Some((
                            "gnome-session-bin",
                            version.to_string(),
                            version >= threshold,
                            evidence,
                        )));
                    }
                }
            }
        }
        PackageSystem::Rpm => {
            if let Some(packages) = installed::rpm_packages(fs)? {
                if let Some(package) = packages.iter().find(|p| {
                    p.name == "gnome-session" && p.files.iter().any(|f| f == GNOME_SESSION)
                }) {
                    if let Some(path) = rpmdb::locate(fs)? {
                        let version = package.evr();
                        let fatal = rpmdb::evrcmp(&version, "50.0").is_ge();
                        let evidence = Evidence::file(path)
                            .with_note(format!("gnome-session records version {version}"));
                        return Ok(Some(("gnome-session", version, fatal, evidence)));
                    }
                }
            }
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use doctor_core::RootFs;
    use doctor_core::testutil::TempTree;

    #[test]
    fn direct_check_and_fix_calls_use_the_system_startup_without_a_home() {
        let tree = TempTree::new();
        tree.file("/etc/os-release", "ID=ubuntu\nVERSION_CODENAME=resolute\n")
            .file("/var/lib/dpkg/status", "Package: regolith-session-flashback\nStatus: install ok installed\nVersion: 3.5.0-1\nArchitecture: amd64\n")
            .file("/usr/share/xsessions/regolith-x11.desktop", "[Desktop Entry]\nExec=/usr/bin/regolith-session-x11-launch\n")
            .file("/etc/regolith/i3/config", "exec pulseaudio\n")
            .file("/usr/share/gnome-session/sessions/regolith-x11.session", "[GNOME Session]\nRequiredComponents=org.gnome.SettingsDaemon.MediaKeys;\n")
            .file("/etc/pulse/client.conf", "default-server=unix:/run/user/1037/pulse/native\n")
            .file("/usr/lib/systemd/user/pipewire-pulse.socket", "[Socket]\nListenStream=%t/pulse/native\n")
            .link(
                "/usr/lib/systemd/user/sockets.target.wants/pipewire-pulse.socket",
                "/usr/lib/systemd/user/pipewire-pulse.socket",
            );
        let mut cx = Context::new(RootFs::new(tree.root()).unwrap());
        let findings = AudioCheck::Duplicate.run(&cx).unwrap();
        assert_eq!(findings.len(), 1);
        let finding = &findings[0];
        assert_eq!(finding.sessions, [Session::I3]);
        assert_eq!(
            finding.evidence[0].path.as_deref(),
            Some("/etc/regolith/i3/config")
        );
        assert_eq!(finding.fixes[0].class, FixClass::ReportOnly);
        let proposals = AudioCheck::Duplicate.fixes(&cx).unwrap();
        assert_eq!(proposals.len(), 1);
        assert_eq!(&proposals[0].finding, finding);
        assert_eq!(proposals[0].repair, Repair::None);

        let proposals = AudioCheck::Routing.fixes(&cx).unwrap();
        assert_eq!(proposals.len(), 1);
        assert_eq!(proposals[0].finding.severity, Severity::Warning);
        assert_eq!(proposals[0].repair, Repair::None);
        tree.file(
            "/etc/passwd",
            "listener:x:1037:1037:Listener:/home/listener:/bin/sh\n",
        );
        cx.user = Some("listener".into());
        assert!(AudioCheck::Routing.run(&cx).unwrap().is_empty());
    }

    #[test]
    fn a_client_assignment_that_disappeared_cannot_be_edited() {
        let tree = TempTree::new();
        let home = "/fixture/user";
        let path = "/fixture/user/.config/pulse/client.conf";
        let original = "# local settings\ndefault-server=tcp:old.example\n";
        tree.file(path, original);
        let mut cx = Context::new(RootFs::new(tree.root()).unwrap());
        cx.home = Some(home.into());
        let audio = Audio::read(&cx).unwrap();
        let assignment = client::assignment(&cx.fs, Some(home), &Default::default()).unwrap();
        assert_eq!(assignment.line, 2);
        let finding = Finding::new(AudioCheck::Routing.id(), Severity::Info, "Remote audio");
        tree.file(path, "# just a comment now\n");
        let shortened = redirect_fix(&audio, assignment.clone(), finding.clone()).unwrap();
        assert_eq!(shortened.repair, Repair::None);
        assert_eq!(shortened.finding.fixes[0].class, FixClass::ReportOnly);
        std::fs::remove_file(tree.path(path)).unwrap();
        let missing = redirect_fix(&audio, assignment, finding).unwrap();
        assert_eq!(missing, shortened);
    }
}
