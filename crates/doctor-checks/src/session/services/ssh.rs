//! SES-019: the SSH sources available to each session, and user overrides.

use doctor_core::fix::Proposal;
use doctor_core::installed::PackageSystem;
use doctor_core::session::env::{Layer, Origin, Var};
use doctor_core::session::{Inputs, SessionModel};
use doctor_core::wm::{self, base_name, lines};
use doctor_core::{CheckError, Evidence, FileKind, Finding, Session, Severity};

use crate::power::units::{PACKAGE_DIR, Unit, Unusable};

use super::super::{SshAgent, World, at};
use super::units::Resolver;
use super::{findings, masked, start_fix};

const SOCKET: &str = "gcr-ssh-agent.socket";
const HOOK: &str = "/etc/X11/xinit/xinitrc.d/60-regolith-x11-ssh-agent.sh";
const XINIT: &str = "/etc/X11/xinit/xinitrc-common";
const XSESSION: &str = "/etc/X11/Xsession.d/90x11-common_ssh-agent";
const OPTIONS: &str = "/etc/X11/Xsession.options";
const KEYRING: &str = "/etc/xdg/autostart/gnome-keyring-ssh.desktop";
const RUNTIME: [&str; 3] = ["$XDG_RUNTIME_DIR", "${XDG_RUNTIME_DIR}", "%t"];

enum Agent {
    Gcr,
    OpenSsh(Evidence),
    None,
}

struct X11 {
    hook: bool,
    fedora: Option<Evidence>,
    precheck: bool,
    debian: Option<Evidence>,
    openssh: bool,
}

impl X11 {
    fn read(inputs: &Inputs) -> Result<Self, CheckError> {
        let fs = &inputs.fs;
        let openssh = fs.kind("/usr/bin/ssh-agent")? == FileKind::File;
        let hook = fs.kind(HOOK)? == FileKind::File;
        let mut fedora = None;
        let mut precheck = false;
        if inputs.system == PackageSystem::Rpm {
            let init = fs.read_to_string(XINIT)?.unwrap_or_default();
            for (i, line) in active_lines(&init) {
                let assignment = line.strip_prefix("export ").unwrap_or(line);
                let starts_ssh_agent = assignment.strip_prefix("SSH_AGENT=").is_some_and(|value| {
                    doctor_core::program::split_words(value)
                        .first()
                        .is_some_and(|word| base_name(word) == "ssh-agent")
                });
                if starts_ssh_agent {
                    fedora
                        .get_or_insert_with(|| at(XINIT, Some(i)).with_note("Fedora OpenSSH wrap"));
                }
                precheck |= RUNTIME
                    .iter()
                    .any(|runtime| line.contains(&format!("{runtime}/gcr/ssh")));
            }
        }
        let mut debian = None;
        if fedora.is_none() && openssh && fs.kind(XSESSION)? == FileKind::File {
            let options = fs.read_to_string(OPTIONS)?.unwrap_or_default();
            if !active_lines(&options).any(|(_, line)| line == "no-use-ssh-agent") {
                debian = active_lines(&options)
                    .find(|(_, line)| *line == "use-ssh-agent")
                    .map(|(i, _)| at(OPTIONS, Some(i)).with_note("Debian OpenSSH wrap"));
            }
        }
        Ok(Self {
            hook,
            fedora,
            precheck,
            debian,
            openssh,
        })
    }

    fn agent(&self, usable: bool, enabled: bool, started: bool) -> Agent {
        if let Some(marker) = &self.fedora {
            if usable && (self.hook || self.precheck && enabled) {
                return Agent::Gcr;
            }
            return if self.openssh {
                Agent::OpenSsh(marker.clone())
            } else {
                Agent::None
            };
        }
        if !enabled {
            if let Some(marker) = &self.debian {
                return Agent::OpenSsh(marker.clone());
            }
        }
        if usable && (enabled || started || self.hook) {
            Agent::Gcr
        } else {
            Agent::None
        }
    }
}

fn active_lines(text: &str) -> impl Iterator<Item = (u32, &str)> {
    text.lines()
        .enumerate()
        .map(|(i, line)| (i as u32 + 1, line.trim()))
        .filter(|(_, line)| !line.is_empty() && !line.starts_with('#'))
}

pub(crate) fn run(world: &World) -> Result<Vec<Finding>, CheckError> {
    Ok(findings(fixes(world)?))
}

pub(crate) fn fixes(world: &World) -> Result<Vec<Proposal>, CheckError> {
    let inputs = &world.inputs;
    let fs = &inputs.fs;
    let units = Resolver::new(fs, inputs.home.as_deref());
    let unusable = units.unusable(SOCKET)?;
    let usable = unusable.is_none();
    let enabled = units.enabled(SOCKET)?;
    let socket_evidence = match units.find(SOCKET)? {
        Unit::Real { path, .. } => Some(Evidence::file(path)),
        _ => None,
    };
    let wm = wm::World::read(fs, inputs.home.as_deref());
    let mut out = Vec::new();
    let mut x11_agent = None;
    let mut sway_agent = None;
    // A root with no session targets or SSH integration has no agent setup to judge.
    let mut integration = !matches!(unusable, Some(Unusable::Absent(_))) || enabled;
    for path in [HOOK, XINIT, XSESSION, KEYRING] {
        if integration {
            break;
        }
        integration = fs.entry_exists(path)?;
    }
    for model in &world.models {
        let session = model.spec.session;
        if let Some((var, origin)) = user_assignment(inputs, model) {
            out.extend(
                broken_assignment(inputs, model, &units, var, origin)?.map(Proposal::manual),
            );
            continue;
        }

        let started = usable && !enabled && units.starts(model.spec, SOCKET)?;
        let x11 = (session == Session::I3)
            .then(|| X11::read(inputs))
            .transpose()?;
        let agent = match &x11 {
            Some(x11) => x11.agent(usable, enabled, started),
            None if usable && (enabled || started) => Agent::Gcr,
            None => Agent::None,
        };
        if matches!(agent, Agent::None) && (integration || units.has_session_target(model.spec)?) {
            let mut f = finding(
                &[session],
                format!("The {session} session has no SSH agent"),
            );
            if let Some(evidence) = &socket_evidence {
                f = f.with_evidence(evidence.clone());
            }
            let proposal = match &unusable {
                Some(Unusable::Masked(path)) => masked(world, SOCKET, path, f),
                Some(reason) => Proposal::manual(f.with_evidence(reason.evidence(SOCKET))),
                None if !enabled
                    && !started
                    && x11.as_ref().is_none_or(|x11| x11.fedora.is_none()) =>
                {
                    let f = f.with_evidence(units.missing_start(model.spec, SOCKET));
                    start_fix(world, model.spec, SOCKET, "gcr-ssh-agent.conf", f)
                }
                None => Proposal::manual(
                    f.with_evidence(
                        Evidence::file("/usr/bin/ssh-agent")
                            .with_note("The selected OpenSSH agent is absent"),
                    ),
                ),
            };
            out.push(proposal);
        }
        match session {
            Session::I3 => x11_agent = Some(agent),
            Session::Sway => sway_agent = Some((agent, model)),
            Session::Gnome => continue,
        }

        for exec in wm.config(fs, session).execs {
            if direct_ssh_agent(&exec.command) {
                out.push(Proposal::manual(finding(
                    &[session],
                    format!("A {session} exec line starts ssh-agent directly without putting its socket in the session environment"),
                ).with_evidence(at(&exec.origin.path, Some(exec.origin.line)))));
            }
        }
    }
    if let (Some(Agent::OpenSsh(evidence)), Some((sway, model))) = (x11_agent, sway_agent) {
        let mut f = finding(
            &[Session::I3, Session::Sway],
            format!(
                "X11 uses OpenSSH but sway {}; keys added in one session are absent from the other. Enable {SOCKET} for both sessions or use the Regolith X11 hook {HOOK}.",
                if matches!(sway, Agent::Gcr) { "uses gcr" } else { "has no agent" },
            ),
        ).with_evidence(evidence);
        if matches!(sway, Agent::None) {
            f = f.with_evidence(match &unusable {
                Some(reason) => reason.evidence(SOCKET),
                None => units.missing_start(model.spec, SOCKET),
            });
        } else if let Some(evidence) = socket_evidence {
            f = f.with_evidence(evidence);
        }
        out.push(Proposal::manual(f));
    }
    Ok(out)
}

fn finding(sessions: &[Session], message: String) -> Finding {
    Finding::new(SshAgent::ID, Severity::Warning, message).with_sessions(sessions)
}

fn user_assignment<'a>(inputs: &Inputs, model: &'a SessionModel) -> Option<(&'a Var, &'a Origin)> {
    let var = model.env.window_manager.get("SSH_AUTH_SOCK")?;
    let origin = var.last()?;
    let path = origin.path.as_deref()?;
    let home = inputs.home.as_deref()?.trim_end_matches('/');
    (path
        .strip_prefix(home)
        .is_some_and(|rest| rest.starts_with('/'))
        && matches!(
            origin.layer,
            Layer::EnvironmentD | Layer::Pam | Layer::Profile | Layer::EnvFile
        ))
    .then_some((var, origin))
}

fn broken_assignment(
    inputs: &Inputs,
    model: &SessionModel,
    units: &Resolver<'_>,
    var: &Var,
    origin: &Origin,
) -> Result<Option<Finding>, CheckError> {
    let Some(value) = var.value.text() else {
        return Ok(None);
    };
    let runtime = model
        .env
        .window_manager
        .get("XDG_RUNTIME_DIR")
        .and_then(|var| var.value.text())
        .filter(|path| path.starts_with('/'))
        .map(str::to_owned)
        .or_else(|| {
            inputs
                .user
                .as_ref()?
                .uid
                .map(|uid| format!("/run/user/{uid}"))
        });
    let suffix = RUNTIME
        .iter()
        .copied()
        .chain(runtime.as_deref())
        .find_map(|prefix| {
            value
                .strip_prefix(prefix.trim_end_matches('/'))
                .and_then(|path| path.strip_prefix('/'))
        });
    let absent = match suffix {
        Some("gcr/ssh") if !units.entry_present(SOCKET)? => format!("{PACKAGE_DIR}/{SOCKET}"),
        Some("keyring/ssh") if !inputs.fs.exists(KEYRING)? => KEYRING.to_owned(),
        _ => return Ok(None),
    };
    let session = model.spec.session;
    Ok(Some(
        finding(
            &[session],
            format!(
                "SSH_AUTH_SOCK names {value} in the {session} session, but its provider is missing"
            ),
        )
        .with_evidence(at(origin.path.as_deref().unwrap_or_default(), origin.line))
        .with_evidence(Evidence::file(absent)),
    ))
}

fn direct_ssh_agent(command: &str) -> bool {
    if unquoted_pipe(command) {
        return false;
    }
    let args = lines::split_args(command);
    let mut words = args
        .iter()
        .map(|arg| lines::strip_quotes(arg))
        .skip_while(|word| word.starts_with("--"));
    if words.next().map(base_name) != Some("ssh-agent") {
        return false;
    }
    while let Some(word) = words.next() {
        match word {
            "-a" | "-E" | "-O" | "-P" | "-t" => {
                words.next();
            }
            "--" => return words.next().is_none(),
            "-" => return false,
            option if option.starts_with('-') => {}
            _ => return false,
        }
    }
    true
}

fn unquoted_pipe(command: &str) -> bool {
    let mut chars = command.chars();
    let mut quote = None;
    while let Some(c) = chars.next() {
        match (quote, c) {
            (None, '|') => return true,
            (None, '"' | '\'') => quote = Some(c),
            (Some(q), c) if q == c => quote = None,
            (None | Some('"'), '\\') => {
                chars.next();
            }
            _ => {}
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::direct_ssh_agent;

    #[test]
    fn flags_direct_agent_processes() {
        for command in [
            "ssh-agent",
            "--no-startup-id /usr/bin/ssh-agent -s",
            "'/usr/bin/ssh-agent' -a '/run/user/1000/with|pipe' -t 60",
            "ssh-agent -P '/usr/lib/*' --",
            r#"ssh-agent -a "/tmp/agent\"|socket""#,
        ] {
            assert!(direct_ssh_agent(command), "{command}");
        }
    }

    #[test]
    fn ignores_shells_pipelines_wrappers_and_commands_run_by_ssh_agent() {
        for command in [
            "sh -c 'eval $(ssh-agent -s)'",
            "ssh-agent -s | tee agent.env",
            "env ssh-agent",
            "ssh-agent -- i3",
            "ssh-agent -t 60 i3",
            "ssh-agent -",
        ] {
            assert!(!direct_ssh_agent(command), "{command}");
        }
    }
}
