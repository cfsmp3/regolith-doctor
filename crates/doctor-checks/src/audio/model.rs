//! The installed sessions and the audio consumers each one launches.

use doctor_core::session::env::Scope;
use doctor_core::session::{Inputs, SessionModel, Spec};
use doctor_core::{CheckError, Context, FileKind, Session};

use crate::desktop::Desktop;
use crate::power::units;

use super::units::{INHIBITOR, Stack};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Backend {
    Pactl,
    Wpctl,
    Pamixer,
    Amixer,
    Pulse,
}

impl Backend {
    pub fn name(self) -> &'static str {
        match self {
            Self::Pactl => "pactl",
            Self::Wpctl => "wpctl",
            Self::Pamixer => "pamixer",
            Self::Amixer => "amixer",
            Self::Pulse => "PulseAudio",
        }
    }

    pub fn speaks_pulse(self) -> bool {
        matches!(self, Self::Pactl | Self::Pamixer | Self::Pulse)
    }
}

#[derive(Clone, Copy)]
pub(super) enum Consumer {
    VolumeKeys { multi_backend: bool },
    SoundBlock,
    Inhibitor,
    MediaKeys,
    Blocklets { volume: bool, microphone: bool },
}

impl Consumer {
    pub fn name(self) -> &'static str {
        match self {
            Self::VolumeKeys { .. } => "volumectl (volume keys)",
            Self::SoundBlock => "i3status-rs sound block",
            Self::Inhibitor => INHIBITOR,
            Self::MediaKeys => "gsd-media-keys",
            Self::Blocklets {
                volume: true,
                microphone: true,
            } => "i3xrocks volume and microphone blocklets",
            Self::Blocklets { volume: true, .. } => "i3xrocks volume blocklet",
            Self::Blocklets { .. } => "i3xrocks microphone blocklet",
        }
    }

    pub fn broken(self) -> &'static str {
        match self {
            Self::VolumeKeys { .. } => "volumectl (volume keys and on-screen display)",
            _ => self.name(),
        }
    }

    pub fn has_wpctl_path(self) -> bool {
        matches!(
            self,
            Self::VolumeKeys {
                multi_backend: true
            } | Self::Blocklets { .. }
        )
    }

    pub fn scope(self) -> Scope {
        match self {
            Self::VolumeKeys { .. } | Self::SoundBlock | Self::Blocklets { .. } => {
                Scope::WindowManager
            }
            Self::Inhibitor | Self::MediaKeys => Scope::Session,
        }
    }
}

#[derive(Default)]
pub(super) struct Backends {
    pub pactl: bool,
    pub wpctl: bool,
    pub pamixer: bool,
    pub amixer: bool,
    pub pipewire: bool,
}

impl Backends {
    fn read(inputs: &Inputs, stack: &Stack) -> Result<Self, CheckError> {
        let has = |program| {
            inputs
                .fs
                .kind(format!("/usr/bin/{program}"))
                .map(|k| k == FileKind::File)
        };
        Ok(Self {
            pactl: has("pactl")?,
            wpctl: has("wpctl")?,
            pamixer: has("pamixer")?,
            amixer: has("amixer")?,
            pipewire: stack.core_usable() && stack.manager_usable(),
        })
    }

    pub fn select(&self, consumer: Consumer, pulse: bool) -> Option<Backend> {
        const PACTL_ONLY: &[Backend] = &[Backend::Pactl];
        const VOLUMECTL: &[Backend] = &[Backend::Pactl, Backend::Wpctl, Backend::Pamixer];
        const BLOCKLETS: &[Backend] = &[Backend::Wpctl, Backend::Pactl, Backend::Amixer];
        const PULSE_ONLY: &[Backend] = &[Backend::Pulse];
        let candidates = match consumer {
            Consumer::VolumeKeys {
                multi_backend: false,
            } => PACTL_ONLY,
            Consumer::VolumeKeys {
                multi_backend: true,
            } => VOLUMECTL,
            Consumer::Blocklets { .. } => BLOCKLETS,
            _ => PULSE_ONLY,
        };
        candidates.iter().copied().find(|backend| match backend {
            Backend::Pactl => self.pactl && pulse,
            Backend::Wpctl => self.wpctl && self.pipewire,
            Backend::Pamixer => self.pamixer && pulse,
            Backend::Amixer => self.amixer,
            Backend::Pulse => pulse,
        })
    }

    pub fn redirected(&self, consumer: Consumer) -> bool {
        self.select(consumer, true)
            .is_some_and(Backend::speaks_pulse)
            && self.select(consumer, false).is_none()
    }
}

pub(super) struct ConsumerTable {
    pub backends: Backends,
    pub sessions: Vec<(Session, Vec<Consumer>)>,
}

impl ConsumerTable {
    fn read(cx: &Context, inputs: &Inputs, stack: &Stack) -> Result<Self, CheckError> {
        let mut desktop = Desktop::load(cx)?;
        let mut sessions = Vec::new();
        for spec in inputs.sessions() {
            let mut consumers = match spec.session {
                Session::I3 => x11_consumers(&mut desktop)?,
                Session::Sway => sway_consumers(&mut desktop)?,
                Session::Gnome => continue,
            };
            if stack.inhibitor_accepts(spec.name) {
                consumers.push(Consumer::Inhibitor);
            }
            sessions.push((spec.session, consumers));
        }
        Ok(Self {
            backends: Backends::read(inputs, stack)?,
            sessions,
        })
    }
}

fn x11_consumers(desktop: &mut Desktop<'_>) -> Result<Vec<Consumer>, CheckError> {
    let mut consumers = Vec::new();
    if desktop
        .session(Session::I3)
        .is_some_and(|info| info.requires("org.gnome.SettingsDaemon.MediaKeys"))
    {
        consumers.push(Consumer::MediaKeys);
    }
    if let Some(bar) = desktop.i3_bar()? {
        let has_block = |name| bar.bar.blocks.iter().any(|block| block.name == name);
        let volume = has_block("volume");
        let microphone = has_block("microphone");
        if volume || microphone {
            consumers.push(Consumer::Blocklets { volume, microphone });
        }
    }
    Ok(consumers)
}

fn sway_consumers(desktop: &mut Desktop<'_>) -> Result<Vec<Consumer>, CheckError> {
    let mut consumers = Vec::new();
    if let Some(script) = desktop.cx.fs.read("/usr/bin/volumectl")? {
        let multi_backend = script
            .split(|&byte| byte == b'\n')
            .any(|line| line.starts_with(b"BACKENDS="));
        consumers.push(Consumer::VolumeKeys { multi_backend });
    }
    if desktop
        .sway_bar_declarations()?
        .iter()
        .any(|block| block.block == "sound" && block.string("driver") == Some("pulseaudio"))
    {
        consumers.push(Consumer::SoundBlock);
    }
    Ok(consumers)
}

pub(super) struct Audio {
    pub inputs: Inputs,
    pub stack: Option<Stack>,
    pub user_dir: Option<String>,
    pub first_dir: String,
    pub consumers: Option<ConsumerTable>,
    pub models: Option<Vec<SessionModel>>,
}

impl Audio {
    pub fn read(cx: &Context) -> Result<Self, CheckError> {
        let inputs = Inputs::read(cx)?;
        let dirs = units::dirs(inputs.home.as_deref());
        Ok(Self {
            user_dir: inputs.home.as_ref().map(|_| dirs[0].clone()),
            first_dir: dirs[0].clone(),
            stack: None,
            inputs,
            consumers: None,
            models: None,
        })
    }

    pub fn load_stack(&mut self) -> Result<(), CheckError> {
        if self.stack.is_none() && !self.inputs.sessions().is_empty() {
            self.stack = Some(Stack::read(&self.inputs.fs, self.inputs.home.as_deref())?);
        }
        Ok(())
    }

    pub fn load_consumers(&mut self, cx: &Context) -> Result<(), CheckError> {
        if self.consumers.is_none() {
            if let Some(stack) = &self.stack {
                self.consumers = Some(ConsumerTable::read(cx, &self.inputs, stack)?);
            }
        }
        Ok(())
    }

    pub fn load_session_models(&mut self) -> Result<(), CheckError> {
        if self.models.is_none() {
            self.models = Some(SessionModel::all(&self.inputs)?);
        }
        Ok(())
    }

    pub fn specs(&self) -> Vec<&'static Spec> {
        self.inputs.sessions()
    }

    pub fn sessions(&self) -> Vec<Session> {
        self.specs().iter().map(|spec| spec.session).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn volumectl_picks_the_first_qualifying_backend() {
        let mut backends = Backends {
            pactl: true,
            wpctl: true,
            pamixer: true,
            pipewire: true,
            ..Backends::default()
        };
        let keys = Consumer::VolumeKeys {
            multi_backend: true,
        };
        assert_eq!(backends.select(keys, true), Some(Backend::Pactl));
        assert_eq!(backends.select(keys, true).unwrap().name(), "pactl");
        assert_eq!(backends.select(keys, false), Some(Backend::Wpctl));
        assert!(!backends.redirected(keys));
        backends.pactl = false;
        assert_eq!(backends.select(keys, true), Some(Backend::Wpctl));
        backends.pipewire = false;
        assert_eq!(backends.select(keys, true), Some(Backend::Pamixer));
        assert_eq!(backends.select(keys, true).unwrap().name(), "pamixer");
        assert_eq!(backends.select(keys, false), None);
        assert!(backends.redirected(keys));
        assert_eq!(
            backends.select(
                Consumer::VolumeKeys {
                    multi_backend: false
                },
                true
            ),
            None
        );
        assert_eq!(
            backends.select(Consumer::MediaKeys, true).unwrap().name(),
            "PulseAudio"
        );
    }
}
