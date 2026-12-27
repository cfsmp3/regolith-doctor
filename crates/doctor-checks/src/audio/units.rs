//! The PulseAudio endpoints and the PipeWire units they run alongside.

use std::path::Path;

use doctor_core::installed::PackageSystem;
use doctor_core::session::join;
use doctor_core::{Evidence, FsError, RootFs};

use crate::power::units::{self, Unit};

pub(crate) const INHIBITOR: &str = "sway-audio-idle-inhibit.service";
pub(super) const SOCKETS: &str = "sockets.target";
pub(super) const DEFAULT: &str = "default.target";
pub(super) const CORE: &str = "pipewire.service";

#[derive(Debug, Clone, Copy)]
pub(super) enum ServerKind {
    PipeWire,
    PulseAudio,
}

impl ServerKind {
    pub fn name(self) -> &'static str {
        match self {
            Self::PipeWire => "PipeWire-Pulse",
            Self::PulseAudio => "PulseAudio",
        }
    }

    pub fn package(self, system: PackageSystem) -> &'static str {
        match (self, system) {
            (Self::PipeWire, PackageSystem::Dpkg) => "pipewire-pulse",
            (Self::PipeWire, PackageSystem::Rpm) => "pipewire-pulseaudio",
            (Self::PulseAudio, _) => "pulseaudio",
        }
    }
}

pub(crate) struct Activation {
    pub name: &'static str,
    pub unit: Unit,
    pub wants: Result<String, Evidence>,
}

impl Activation {
    pub fn read(
        fs: &RootFs,
        home: Option<&str>,
        name: &'static str,
        target: &str,
    ) -> Result<Self, FsError> {
        let (first, real) = units::find_with_real(fs, home, name)?;
        Ok(Self {
            name,
            unit: if real { first } else { Unit::Absent },
            wants: units::wanted(fs, home, target, name)?,
        })
    }

    pub fn wanted(&self) -> bool {
        self.real() && self.wants.is_ok()
    }

    pub fn real(&self) -> bool {
        matches!(self.unit, Unit::Real { .. })
    }

    pub(crate) fn inhibitor_accepts(&self, desktop: &str) -> bool {
        if let Unit::Real { text, .. } = &self.unit {
            return self.wanted() && accepts_desktop(text, desktop);
        }
        false
    }

    pub fn user_link(&self, dir: &str) -> Option<&str> {
        let path = self.wants.as_ref().ok()?;
        (self.wanted() && Path::new(path).starts_with(dir)).then_some(path)
    }

    pub fn evidence(&self, dir: &str) -> Option<Evidence> {
        match &self.unit {
            Unit::Absent => Some(
                Evidence::file(join(dir, self.name))
                    .with_note(format!("{} is not installed", self.name)),
            ),
            Unit::Masked(path) => {
                Some(Evidence::file(path).with_note(format!("{} is masked", self.name)))
            }
            Unit::Real { .. } => None,
        }
    }

    pub fn unmask(&self, user_dir: Option<&str>) -> Option<String> {
        match (&self.unit, user_dir) {
            (Unit::Masked(path), Some(dir)) if Path::new(path).starts_with(dir) => {
                Some(format!("systemctl --user unmask {}", self.name))
            }
            _ => None,
        }
    }

    pub fn enable(&self) -> String {
        format!("systemctl --user enable {}", self.name)
    }
}

pub(super) struct Server {
    pub kind: ServerKind,
    pub socket: Activation,
    pub service: Activation,
}

impl Server {
    pub fn read(fs: &RootFs, home: Option<&str>, kind: ServerKind) -> Result<Self, FsError> {
        let (socket, service) = match kind {
            ServerKind::PipeWire => ("pipewire-pulse.socket", "pipewire-pulse.service"),
            ServerKind::PulseAudio => ("pulseaudio.socket", "pulseaudio.service"),
        };
        Ok(Self {
            kind,
            socket: Activation::read(fs, home, socket, SOCKETS)?,
            service: Activation::read(fs, home, service, DEFAULT)?,
        })
    }

    pub fn starting_link(&self) -> Option<&str> {
        if !self.socket.real() {
            return None;
        }
        [&self.socket, &self.service]
            .into_iter()
            .find(|entry| entry.wanted())
            .and_then(|entry| entry.wants.as_deref().ok())
    }

    pub fn usable(&self) -> bool {
        self.starting_link().is_some()
    }

    pub fn evidence(&self, dir: &str) -> Evidence {
        self.socket
            .evidence(dir)
            .or_else(|| self.socket.wants.as_ref().err().cloned())
            .expect("an unusable server has a bad socket or missing socket activation")
    }

    pub fn command(&self, user_dir: Option<&str>) -> Option<String> {
        self.socket
            .unmask(user_dir)
            .or_else(|| self.socket.real().then(|| self.socket.enable()))
    }

    pub fn listening_paths(&self, runtime: &str) -> Vec<String> {
        if !self.usable() {
            return Vec::new();
        }
        let Unit::Real { text, .. } = &self.socket.unit else {
            return Vec::new();
        };
        let mut paths = Vec::new();
        for value in values(text, "Socket", "ListenStream") {
            if value.is_empty() {
                paths.clear();
            } else {
                let path = value.replace("%t", runtime);
                if path.starts_with('/') {
                    paths.push(path);
                }
            }
        }
        paths
    }
}

pub(super) struct Stack {
    pub servers: [Server; 2],
    pub core: [Activation; 2],
    pub managers: [Activation; 2],
    pub inhibitor: Activation,
}

impl Stack {
    pub fn read(fs: &RootFs, home: Option<&str>) -> Result<Self, FsError> {
        Ok(Self {
            servers: [
                Server::read(fs, home, ServerKind::PipeWire)?,
                Server::read(fs, home, ServerKind::PulseAudio)?,
            ],
            core: [
                Activation::read(fs, home, "pipewire.socket", SOCKETS)?,
                Activation::read(fs, home, CORE, DEFAULT)?,
            ],
            managers: [
                Activation::read(fs, home, "wireplumber.service", CORE)?,
                Activation::read(fs, home, "pipewire-media-session.service", CORE)?,
            ],
            inhibitor: read_inhibitor(fs, home)?,
        })
    }

    pub fn pulse_usable(&self) -> bool {
        self.servers.iter().any(Server::usable)
    }

    pub fn core_usable(&self) -> bool {
        self.core.iter().all(Activation::real)
            && (self.servers[0].usable() || self.core.iter().any(Activation::wanted))
    }

    pub fn manager_usable(&self) -> bool {
        self.managers.iter().any(Activation::wanted)
    }

    pub fn inhibitor_accepts(&self, desktop: &str) -> bool {
        self.inhibitor.inhibitor_accepts(desktop)
    }
}

pub(crate) fn read_inhibitor(fs: &RootFs, home: Option<&str>) -> Result<Activation, FsError> {
    Activation::read(fs, home, INHIBITOR, "graphical-session.target")
}

fn values<'a>(text: &'a str, section: &'a str, key: &'a str) -> impl Iterator<Item = &'a str> {
    let mut current = "";
    text.lines().filter_map(move |line| {
        let line = line.trim();
        if let Some(header) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            current = header;
            return None;
        }
        if current != section || line.starts_with(['#', ';']) {
            return None;
        }
        let (name, value) = line.split_once('=')?;
        (name.trim() == key).then_some(value.trim())
    })
}

fn accepts_desktop(text: &str, desktop: &str) -> bool {
    let mut required = true;
    let mut alternatives = None;
    for value in values(text, "Unit", "ConditionEnvironment") {
        if value.is_empty() {
            required = true;
            alternatives = None;
            continue;
        }
        let (trigger, value) = value
            .strip_prefix('|')
            .map_or((false, value), |s| (true, s));
        let (negated, value) = value
            .strip_prefix('!')
            .map_or((false, value), |s| (true, s));
        let value = value.trim_matches(['\'', '"']);
        let matches = match value.split_once('=') {
            Some(("XDG_SESSION_DESKTOP", test)) => test == desktop,
            None if value == "XDG_SESSION_DESKTOP" => true,
            _ => continue,
        } != negated;
        if trigger {
            alternatives = Some(alternatives.unwrap_or(false) || matches);
        } else {
            required &= matches;
        }
    }
    required && alternatives.unwrap_or(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use doctor_core::testutil::TempTree;

    #[test]
    fn first_real_unit_wins_and_only_masks_mean_absent() {
        let tree = TempTree::new();
        tree.file("/usr/lib/systemd/user/pulseaudio.socket", "");
        let fs = RootFs::new(tree.root()).unwrap();
        let read = || Server::read(&fs, Some("/home/u"), ServerKind::PulseAudio).unwrap();
        assert_eq!(read().socket.unit, Unit::Absent);
        tree.file("/usr/local/lib/systemd/user/pulseaudio.socket", "[Socket]");
        assert!(read().socket.real());
        tree.link("/etc/systemd/user/pulseaudio.socket", "/dev/null");
        assert_eq!(
            read().socket.unit,
            Unit::Masked("/etc/systemd/user/pulseaudio.socket".to_owned()),
        );
        tree.file("/home/u/.config/systemd/user/pulseaudio.socket", "[Socket]");
        assert!(read().socket.real());
    }

    #[test]
    fn a_live_link_for_either_unit_still_requires_an_unmasked_socket() {
        let tree = TempTree::new();
        tree.file(
            "/usr/lib/systemd/user/pipewire-pulse.socket",
            "[Socket]\nListenStream=%t/pulse/native\n",
        )
        .file("/usr/lib/systemd/user/pipewire-pulse.service", "[Service]")
        .link(
            "/etc/systemd/user/default.target.wants/pipewire-pulse.service",
            "/usr/lib/systemd/user/pipewire-pulse.service",
        );
        let fs = RootFs::new(tree.root()).unwrap();
        let read = || Server::read(&fs, Some("/home/u"), ServerKind::PipeWire).unwrap();
        assert!(read().usable());
        assert_eq!(
            read().listening_paths("/run/user/42"),
            ["/run/user/42/pulse/native"]
        );
        tree.link(
            "/home/u/.config/systemd/user/default.target.wants/pipewire-pulse.service",
            "/broken/pipewire-pulse.service",
        );
        assert!(!read().usable());
        tree.link(
            "/etc/systemd/user/sockets.target.wants/pipewire-pulse.socket",
            "/usr/lib/systemd/user/pipewire-pulse.socket",
        );
        assert!(read().usable());
        tree.file("/home/u/.config/systemd/user/pipewire-pulse.socket", "");
        assert!(!read().usable());
    }

    #[test]
    fn pulse_activation_can_pull_in_the_core_but_managers_need_their_own_wants_link() {
        let tree = TempTree::new();
        for unit in [
            "pipewire.socket",
            CORE,
            "pipewire-pulse.socket",
            "pipewire-media-session.service",
        ] {
            tree.file(&join(units::SYSTEM_DIRS[2], unit), "[Unit]");
        }
        let fs = RootFs::new(tree.root()).unwrap();
        let read = || Stack::read(&fs, Some("/home/u")).unwrap();
        assert!(!read().core_usable());
        assert!(!read().manager_usable());
        tree.link(
            "/usr/lib/systemd/user/sockets.target.wants/pipewire-pulse.socket",
            "/usr/lib/systemd/user/pipewire-pulse.socket",
        )
        .link(
            "/etc/systemd/user/pipewire-session-manager.service",
            "/usr/lib/systemd/user/pipewire-media-session.service",
        );
        assert!(read().core_usable());
        assert!(!read().manager_usable());
        tree.link(
            "/etc/systemd/user/pipewire.service.wants/pipewire-media-session.service",
            "/usr/lib/systemd/user/pipewire-media-session.service",
        );
        assert!(read().manager_usable());
        tree.link("/etc/systemd/user/pipewire.service", "/dev/null");
        assert!(!read().core_usable());
    }

    #[test]
    fn inhibitor_environment_conditions_are_conjoined_with_trigger_alternatives() {
        let conditions = "[Unit]\nConditionEnvironment=|XDG_SESSION_DESKTOP=other\nConditionEnvironment=|XDG_SESSION_DESKTOP=regolith-wayland\n";
        assert!(accepts_desktop(conditions, "regolith-wayland"));
        assert!(!accepts_desktop(conditions, "regolith-x11"));
        let required =
            format!("{conditions}ConditionEnvironment=!XDG_SESSION_DESKTOP=regolith-wayland\n");
        assert!(!accepts_desktop(&required, "regolith-wayland"));
        let reset = format!(
            "{required}ConditionEnvironment=\n# ignore this condition\nConditionEnvironment=OTHER=value\nConditionEnvironment=XDG_SESSION_DESKTOP\n"
        );
        assert!(accepts_desktop(&reset, "regolith-x11"));
    }

    #[test]
    fn listen_stream_reset_leaves_only_absolute_unix_sockets() {
        let tree = TempTree::new();
        tree.file(
            "/usr/lib/systemd/user/pulseaudio.socket",
            "[Socket]\nListenStream=%t/old\nListenStream=\nListenStream=4713\nListenStream=%t/pulse/native\n",
        )
        .link(
            "/usr/lib/systemd/user/sockets.target.wants/pulseaudio.socket",
            "/usr/lib/systemd/user/pulseaudio.socket",
        );
        let fs = RootFs::new(tree.root()).unwrap();
        let server = Server::read(&fs, None, ServerKind::PulseAudio).unwrap();
        assert_eq!(
            server.listening_paths("/run/user/42"),
            ["/run/user/42/pulse/native"]
        );
    }
}
