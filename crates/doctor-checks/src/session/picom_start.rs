//! The configuration and installed build used by i3's picom starts.

use std::collections::BTreeMap;

use doctor_core::dpkg::{self, Package};
use doctor_core::installed::PackageSystem;
use doctor_core::picom::{self, Config, Dirs, ReadError, ReadProfile};
use doctor_core::session::env::Scope;
use doctor_core::wm::{self, Exec};
use doctor_core::xres::session::{self as xsession, Resolved};
use doctor_core::{CheckError, Evidence, FileKind, RootFs, Session};

use super::input_methods::markers;
use super::{World, at};
use crate::compositor_exec::{INIT, exec_programs};
use crate::xres::other_home;

pub(super) const PACKAGE: &str = "regolith-compositor-picom-glx";
pub(super) const USER_CONFIG: &str = ".config/regolith3/picom/config";
const CONFIG_KEY: &str = "regolith.compositor.picom.config";
pub(super) const SYSTEM_CONFIG: &str = "/etc/regolith/picom/config";
const PICOM: &str = "/usr/bin/picom";

pub(super) const BACKEND_REQUIRED: &str = "Backend not specified";
pub(super) const TYPE_REQUIRED: &str = "Target type cannot be determined";
pub(super) const SW_OPTI: &str = "The sw-opti";
pub(super) const SWAP_REMOVED: &str = "glx-swap-method has been removed";
pub(super) const SHADER_REMOVED: &str = "glx-use-gpushader4 has been removed";
pub(super) const DEPRECATION: &str = "is deprecated, please remove it from your config file";
pub(super) const WARNING_BOX: &str = "picom Warning!";
pub(super) const RULES_FATAL: &str = "Couldn't parse window rules";
pub(super) const LIBCONFIG_15: &str = "libconfig.so.9";

const MARKERS: [&str; 9] = [
    BACKEND_REQUIRED,
    TYPE_REQUIRED,
    SW_OPTI,
    SWAP_REMOVED,
    SHADER_REMOVED,
    DEPRECATION,
    WARNING_BOX,
    RULES_FATAL,
    LIBCONFIG_15,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Profile {
    pub(super) requires_backend: bool,
    pub(super) requires_type: bool,
    pub(super) sw_opti: bool,
    pub(super) swap_removed: bool,
    pub(super) shader_removed: bool,
    pub(super) deprecation: bool,
    pub(super) warning_box: bool,
    pub(super) rules_fatal: bool,
    pub(super) libconfig_15: bool,
}

impl Profile {
    pub(super) const PICOM_11: Self =
        Self::from_markers([false, true, true, true, true, false, false, false, true]);
    pub(super) const PICOM_12: Self =
        Self::from_markers([true, false, true, true, true, false, false, false, false]);
    pub(super) const PICOM_13: Self =
        Self::from_markers([true, false, false, false, false, true, true, true, false]);

    const fn from_markers(
        [
            requires_backend,
            requires_type,
            sw_opti,
            swap_removed,
            shader_removed,
            deprecation,
            warning_box,
            rules_fatal,
            libconfig_15,
        ]: [bool; 9],
    ) -> Self {
        Self {
            requires_backend,
            requires_type,
            sw_opti,
            swap_removed,
            shader_removed,
            deprecation,
            warning_box,
            rules_fatal,
            libconfig_15,
        }
    }

    pub(super) fn reads_as(self) -> ReadProfile {
        ReadProfile {
            xdg_includes: self.requires_backend,
            libconfig_15: self.libconfig_15,
        }
    }

    pub(super) fn is_13(self) -> bool {
        self.requires_backend && !self.sw_opti
    }
}

/// How a start runs picom.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Kind {
    /// Through Regolith's init.
    Init,
    /// Directly, with these arguments.
    Direct(Vec<String>),
}

/// The compositor starts of an exec line's command.
pub(super) fn starts(command: &str, picom_glx: bool) -> Vec<Kind> {
    exec_programs(command)
        .into_iter()
        .filter_map(|(program, args)| match program.as_str() {
            INIT if picom_glx => Some(Kind::Init),
            _ if wm::base_name(&program) == "picom" => Some(Kind::Direct(args)),
            _ => None,
        })
        .collect()
}

/// What a direct start's command line sets.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(super) struct Cli {
    pub(super) config: Option<String>,
    pub(super) backend: Option<String>,
    pub(super) fence: bool,
}

impl Cli {
    /// Reads picom's options from its arguments; the last of a repeated
    /// option counts, and `--` ends the options.
    pub(super) fn parse(args: &[String]) -> Cli {
        let mut cli = Cli::default();
        let mut args = args.iter();
        while let Some(arg) = args.next() {
            if arg == "--" {
                break;
            } else if arg == "--xrender-sync-fence" {
                cli.fence = true;
            } else if let Some(value) = arg.strip_prefix("--config=") {
                cli.config = Some(value.to_owned());
            } else if let Some(value) = arg.strip_prefix("--backend=") {
                cli.backend = Some(value.to_owned());
            } else if arg == "--config" {
                if let Some(value) = args.next() {
                    cli.config = Some(value.clone());
                }
            } else if arg == "--backend" {
                if let Some(value) = args.next() {
                    cli.backend = Some(value.clone());
                }
            }
        }
        cli
    }
}

pub(super) struct Start {
    pub(super) exec: Exec,
    pub(super) kind: Kind,
    pub(super) cli: Cli,
    pub(super) path: Option<String>,
    pub(super) other_home: bool,
}

impl Start {
    pub(super) fn origin(&self) -> Evidence {
        at(&self.exec.origin.path, Some(self.exec.origin.line))
    }
}

/// The package database and stanza evidence used by the compositor checks.
pub(super) struct Packages {
    path: &'static str,
    pub(super) picom: Option<Package>,
    pub(super) provider: Option<Package>,
}

impl Packages {
    fn read(world: &World) -> Result<Self, CheckError> {
        let inputs = &world.inputs;
        let path = match inputs.system {
            PackageSystem::Dpkg => dpkg::STATUS,
            PackageSystem::Rpm => doctor_core::rpmdb::locate(&inputs.fs)?.unwrap_or(PICOM),
        };
        let installed = |name| {
            inputs
                .packages
                .iter()
                .find(|p| p.name == name && p.is_present())
                .cloned()
        };
        Ok(Self {
            path,
            picom: installed("picom"),
            provider: installed(PACKAGE),
        })
    }

    pub(super) fn evidence(&self, package: &Package, note: impl Into<String>) -> Evidence {
        let mut evidence =
            at(self.path, (package.line != 0).then_some(package.line)).with_note(note);
        evidence.package = Some(package.name.clone());
        evidence
    }

    pub(super) fn picom_evidence(&self, reason: &str) -> Evidence {
        match &self.picom {
            Some(p) => {
                let version = p.recorded_version().unwrap_or("unknown version");
                self.evidence(p, format!("picom {version}: {reason}"))
            }
            None => Evidence::file(PICOM)
                .with_note(format!("picom (package version unavailable): {reason}")),
        }
    }
}

/// The upstream portion of dpkg's Version or the Version portion of rpm's
/// recorded EVR. rpm Version and Release cannot themselves contain a dash.
pub(super) fn upstream_version(recorded: &str) -> &str {
    let version = match recorded.split_once(':') {
        Some((epoch, rest)) if !epoch.is_empty() && epoch.bytes().all(|b| b.is_ascii_digit()) => {
            rest
        }
        _ => recorded,
    };
    version
        .rsplit_once('-')
        .map_or(version, |(upstream, _)| upstream)
}

pub(super) struct Model {
    pub(super) profile: Option<Profile>,
    pub(super) packages: Packages,
    pub(super) dirs: Dirs,
    pub(super) starts: Vec<Start>,
    pub(super) configs: BTreeMap<String, Result<Config, ReadError>>,
    wm: wm::World,
    resolved: Resolved,
    pub(super) look_config: Option<String>,
    defaults: Config,
}

impl Model {
    pub(super) fn read(world: &World) -> Result<Option<Self>, CheckError> {
        let Some(session) = world.models.iter().find(|m| m.spec.session == Session::I3) else {
            return Ok(None);
        };
        let fs = &world.inputs.fs;
        let home = world.inputs.home.as_deref();
        let wm = wm::World::read(fs, home);
        let resolved = xsession::resolve(fs, wm.home(), Session::I3);
        let env = |name: &str| {
            session
                .env
                .scope(Scope::WindowManager)
                .get(name)
                .and_then(|v| v.value.text())
                .map(str::to_owned)
        };
        let dirs = Dirs::new(
            home,
            env("XDG_CONFIG_HOME").as_deref(),
            env("XDG_CONFIG_DIRS").as_deref(),
        );
        let packages = Packages::read(world)?;
        let profile = markers(fs, PICOM, MARKERS.map(str::as_bytes))?.map(Profile::from_markers);
        let own = world
            .inputs
            .in_home(USER_CONFIG)
            .filter(|p| fs.kind(p).ok() == Some(FileKind::File));
        let resource = resolved.lookup(CONFIG_KEY.as_bytes()).map(|entry| {
            let def = &entry.definition;
            (
                String::from_utf8_lossy(&def.value).trim().to_owned(),
                def.path.clone(),
            )
        });
        let look_config = resource.as_ref().and_then(|(path, origin)| {
            let folder = resolved.look().folder.as_deref()?;
            under(folder, origin).then(|| path.clone())
        });
        let system = || {
            resource
                .as_ref()
                .map_or_else(|| SYSTEM_CONFIG.to_owned(), |(path, _)| path.clone())
        };
        let mut reader = Self {
            profile,
            packages,
            starts: Vec::new(),
            configs: BTreeMap::new(),
            dirs,
            look_config,
            wm,
            defaults: Config::default(),
            resolved,
        };
        let config = reader.wm.config(fs, Session::I3);
        let search = picom::find(fs, home, &reader.dirs);
        for exec in config.execs {
            for kind in starts(&exec.command, reader.packages.provider.is_some()) {
                let cli = match &kind {
                    Kind::Init if fs.canonical(INIT)?.is_none() => continue,
                    Kind::Init => Cli::default(),
                    Kind::Direct(args) => Cli::parse(args),
                };
                let path = match kind {
                    Kind::Init => Some(own.clone().unwrap_or_else(system)),
                    Kind::Direct(_) => cli.config.clone().or_else(|| search.clone()),
                };
                let other_home = kind == Kind::Init
                    && own.is_none()
                    && resource.as_ref().is_some_and(|(value, origin)| {
                        home.is_some_and(|home| {
                            reader.wm.in_home(origin)
                                && other_home(home, value).is_some()
                                && fs.kind(value).ok() == Some(FileKind::Missing)
                        })
                    });
                if let Some(path) = &path {
                    reader.configs.entry(path.clone()).or_insert_with(|| {
                        if !path.starts_with('/') {
                            return Err(ReadError::Open(path.clone()));
                        }
                        match profile {
                            Some(profile) => {
                                picom::read_with_profile(fs, path, &reader.dirs, profile.reads_as())
                            }
                            None => picom::read(fs, path, &reader.dirs),
                        }
                    });
                }
                reader.starts.push(Start {
                    exec: exec.clone(),
                    kind,
                    cli,
                    path,
                    other_home,
                });
            }
        }
        Ok(Some(reader))
    }

    pub(super) fn config(&self, start: &Start) -> Result<&Config, &ReadError> {
        match &start.path {
            Some(path) => self.configs[path].as_ref(),
            None => Ok(&self.defaults),
        }
    }

    pub(super) fn resource(&self, key: &str) -> Option<(String, Evidence)> {
        let def = &self.resolved.lookup(key.as_bytes())?.definition;
        Some((
            String::from_utf8_lossy(&def.value).trim().to_owned(),
            at(&def.path, Some(def.line)),
        ))
    }

    pub(super) fn real_in_home(&self, fs: &RootFs, path: &str) -> Option<String> {
        let real = fs
            .canonical(path)
            .ok()
            .flatten()?
            .to_string_lossy()
            .into_owned();
        self.wm.in_home(&real).then_some(real)
    }

    pub(super) fn in_home(&self, path: &str) -> bool {
        self.wm.in_home(path)
    }
}

fn under(dir: &str, path: &str) -> bool {
    path.strip_prefix(dir.trim_end_matches('/'))
        .is_some_and(|rest| rest.starts_with('/'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profiles_follow_the_literal_sets() {
        assert_eq!(
            Profile::from_markers([false, true, true, true, true, false, false, false, true]),
            Profile::PICOM_11
        );
        assert_eq!(
            Profile::from_markers([true, false, true, true, true, false, false, false, false]),
            Profile::PICOM_12
        );
        assert_eq!(
            Profile::from_markers([true, false, false, false, false, true, true, true, false]),
            Profile::PICOM_13
        );
        assert!(Profile::PICOM_11.reads_as().libconfig_15);
        assert!(!Profile::PICOM_11.reads_as().xdg_includes);
        assert!(Profile::PICOM_12.reads_as().xdg_includes);
        assert!(Profile::PICOM_13.is_13());
    }

    #[test]
    fn upstream_part_excludes_epoch_and_distribution_revision() {
        for (raw, expected) in [
            ("12.5-1build1", "12.5"),
            ("42:12.5-1", "12.5"),
            ("1:12.5-rc1-2", "12.5-rc1"),
            ("13", "13"),
            ("2:13-1.fc44", "13"),
        ] {
            assert_eq!(upstream_version(raw), expected);
        }
    }

    #[test]
    fn direct_options_take_the_last_value_and_end_at_the_delimiter() {
        let args = [
            "--config=old.conf",
            "--config",
            "/etc/picom.conf",
            "--backend=xrender",
            "--backend",
            "glx",
            "--xrender-sync-fence",
            "--",
            "--backend=egl",
        ]
        .map(str::to_owned);
        assert_eq!(
            Cli::parse(&args),
            Cli {
                config: Some("/etc/picom.conf".to_owned()),
                backend: Some("glx".to_owned()),
                fence: true,
            }
        );
        for option in ["--config", "--backend"] {
            assert_eq!(Cli::parse(&[option.to_owned()]), Cli::default());
        }
    }
}
