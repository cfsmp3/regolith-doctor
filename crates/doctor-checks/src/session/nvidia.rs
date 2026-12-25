//! File-backed facts about the installed proprietary NVIDIA driver.

use std::collections::BTreeMap;

use doctor_core::dpkg::{self, Package};
use doctor_core::installed::PackageSystem;
use doctor_core::os_release;
use doctor_core::program::split_words;
use doctor_core::session::{Inputs, join};
use doctor_core::{CheckError, Evidence, FileKind, FsError, RootFs};

use super::{at, glx::numbered_drm_entry, input_methods::markers};

pub(super) const SWAY_BIN: &str = "/usr/bin/sway";
pub(super) const XWAYLAND_BIN: &str = "/usr/bin/Xwayland";
pub(super) const MODULES: &str = "/proc/modules";
const VERSION: &str = "/sys/module/nvidia/version";
const MODESET_FILE: &str = "/sys/module/nvidia_drm/parameters/modeset";
const PARAMS: &str = "/proc/driver/nvidia/params";
const PRIME: &str = "/etc/prime-discrete";
const GRUB: &str = "/etc/default/grub";
const CMDLINE: &str = "/etc/kernel/cmdline";
const OLD_MARKER: &[u8] = b"Proprietary Nvidia drivers are NOT supported";
const DISPLAYLINK_MARKER: &[u8] = b"Proprietary DisplayLink drivers are in use";
const DRM_MARKER: &[u8] = b"Proprietary drivers are NOT supported";
const SWAY_SYNC: &[u8] = b"wlr_linux_drm_syncobj_manager_v1_create";
const XWAYLAND_SYNC: &[u8] = b"wp_linux_drm_syncobj_manager_v1";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Rule {
    Old,
    Drm,
    Fallback,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Distro {
    Ubuntu,
    Debian,
    Fedora,
    Unknown,
}

impl Distro {
    fn read(fs: &RootFs) -> Result<Self, FsError> {
        let Some(release) = os_release::read(fs)? else {
            return Ok(Self::Unknown);
        };
        let id = release.id();
        let like = release.id_like();
        let names = |name: &str| id == name || like.iter().any(|other| other == name);
        Ok(if names("ubuntu") {
            Self::Ubuntu
        } else if names("fedora") {
            Self::Fedora
        } else if names("debian") {
            Self::Debian
        } else {
            Self::Unknown
        })
    }
}

#[derive(Clone)]
pub(super) struct Value {
    pub number: u32,
    pub evidence: Evidence,
}

impl Value {
    fn new(number: u32, evidence: Evidence) -> Self {
        Self { number, evidence }
    }

    fn driver_default(&self, name: &str, number: u32) -> Self {
        Self::new(
            number,
            self.evidence.clone().with_note(format!(
                "{name}={number} is the built-in driver default for NVIDIA series {}",
                self.number
            )),
        )
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Parameter {
    Modeset,
    Preserve,
    Notifiers,
}

impl Parameter {
    fn name(self) -> &'static str {
        match self {
            Self::Modeset => "modeset",
            Self::Preserve => "PreserveVideoMemoryAllocations",
            Self::Notifiers => "UseKernelSuspendNotifiers",
        }
    }

    fn configured(module: &str, name: &str) -> Option<Self> {
        match (module, name) {
            ("nvidia-drm", "modeset") => Some(Self::Modeset),
            ("nvidia", "NVreg_PreserveVideoMemoryAllocations") => Some(Self::Preserve),
            ("nvidia", "NVreg_UseKernelSuspendNotifiers") => Some(Self::Notifiers),
            _ => None,
        }
    }
}

fn module_name(name: &str) -> String {
    match name.replace('_', "-").as_str() {
        "nvidia-current" => "nvidia".into(),
        "nvidia-current-drm" => "nvidia-drm".into(),
        other => other.to_owned(),
    }
}

fn boolean(value: &str) -> Option<u32> {
    match value.to_ascii_lowercase().as_str() {
        "1" | "y" | "t" | "on" => Some(1),
        "0" | "n" | "f" | "of" => Some(0),
        _ => None,
    }
}

#[derive(Default)]
struct Config {
    options: BTreeMap<Parameter, Value>,
    nouveau: bool,
    nvidia_blacklisted: bool,
}

impl Config {
    fn set(&mut self, module: &str, word: &str, source: &Evidence) {
        let (name, number) = match word.split_once('=') {
            Some((name, value)) => (name, boolean(value)),
            None => (word, Some(1)),
        };
        if let (Some(parameter), Some(number)) = (Parameter::configured(module, name), number) {
            self.options.insert(
                parameter,
                Value::new(number, source.clone().with_note(format!("{name}={number}"))),
            );
        }
    }

    fn read(fs: &RootFs) -> Result<Self, FsError> {
        let mut config = Self::default();
        let mut files = BTreeMap::new();
        for dir in [
            "/etc/modprobe.d",
            "/run/modprobe.d",
            "/usr/local/lib/modprobe.d",
            "/usr/lib/modprobe.d",
            "/lib/modprobe.d",
        ] {
            for name in fs
                .read_dir(dir)?
                .into_iter()
                .filter(|name| name.ends_with(".conf"))
            {
                files
                    .entry(name.clone())
                    .or_insert_with(|| join(dir, &name));
            }
        }
        for path in files.values() {
            for (index, line) in fs
                .read_to_string(path)?
                .unwrap_or_default()
                .lines()
                .enumerate()
            {
                let words = split_words(line);
                let words = words.iter().take_while(|word| !word.starts_with('#'));
                let words: Vec<_> = words.map(String::as_str).collect();
                match words.as_slice() {
                    ["options", module, options @ ..] => {
                        let module = module_name(module);
                        let source = at(path, Some(index as u32 + 1));
                        for word in options {
                            config.set(&module, word, &source);
                        }
                    }
                    ["blacklist", "nouveau", ..] | ["alias", "nouveau", "off", ..] => {
                        config.nouveau = true;
                    }
                    ["blacklist", module, ..] if module_name(module) == "nvidia" => {
                        config.nvidia_blacklisted = true;
                    }
                    _ => {}
                }
            }
        }
        let mut grub = [None, None];
        Self::read_grub(fs, GRUB, &mut grub)?;
        for path in files_with_suffix(fs, "/etc/default/grub.d", ".cfg")? {
            Self::read_grub(fs, &path, &mut grub)?;
        }
        for (value, source) in grub.into_iter().flatten() {
            config.command_line(&value, &source);
        }
        // Newlines in this file are whitespace, but retain the originating
        // line so the user can locate the option that took effect.
        for (index, line) in fs
            .read_to_string(CMDLINE)?
            .unwrap_or_default()
            .lines()
            .enumerate()
        {
            config.command_line(line, &at(CMDLINE, Some(index as u32 + 1)));
        }
        for path in files_with_suffix(fs, "/boot/loader/entries", ".conf")? {
            for (index, line) in fs
                .read_to_string(&path)?
                .unwrap_or_default()
                .lines()
                .enumerate()
            {
                if let Some(("options", value)) = line.trim_start().split_once(char::is_whitespace)
                {
                    config.command_line(value, &at(&path, Some(index as u32 + 1)));
                }
            }
        }
        Ok(config)
    }

    fn read_grub(
        fs: &RootFs,
        path: &str,
        values: &mut [Option<(String, Evidence)>; 2],
    ) -> Result<(), FsError> {
        for (index, line) in fs
            .read_to_string(path)?
            .unwrap_or_default()
            .lines()
            .enumerate()
        {
            let Some((name, value)) = os_release::parse_line(line) else {
                continue;
            };
            let slot = match name {
                "GRUB_CMDLINE_LINUX" => 0,
                "GRUB_CMDLINE_LINUX_DEFAULT" => 1,
                _ => continue,
            };
            values[slot] = Some((value, at(path, Some(index as u32 + 1))));
        }
        Ok(())
    }

    fn command_line(&mut self, line: &str, source: &Evidence) {
        for word in split_words(line)
            .into_iter()
            .take_while(|word| !word.starts_with('#'))
        {
            if let Some(list) = word.strip_prefix("modprobe.blacklist=") {
                self.nouveau |= list.split(',').any(|module| module == "nouveau");
            } else if let Some((module, option)) = word.split_once('.') {
                self.set(&module_name(module), option, source);
            }
        }
    }
}

fn files_with_suffix(fs: &RootFs, dir: &str, suffix: &str) -> Result<Vec<String>, FsError> {
    let mut names = fs.read_dir(dir)?;
    names.sort_unstable();
    Ok(names
        .into_iter()
        .filter(|name| name.ends_with(suffix))
        .map(|name| join(dir, &name))
        .collect())
}

fn is_driver(package: &Package, system: PackageSystem, distro: Distro) -> bool {
    let name = package.name.as_str();
    package.is_installed()
        && match system {
            PackageSystem::Dpkg => {
                (distro == Distro::Debian
                    && matches!(name, "nvidia-driver" | "nvidia-kernel-support"))
                    || ["nvidia-driver-", "nvidia-kernel-common-", "nvidia-dkms-"]
                        .iter()
                        .any(|prefix| {
                            name.strip_prefix(prefix).is_some_and(|suffix| {
                                !suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_digit())
                            })
                        })
            }
            PackageSystem::Rpm => {
                matches!(name, "xorg-x11-drv-nvidia" | "akmod-nvidia" | "kmod-nvidia")
            }
        }
}

fn series(version: &str) -> Option<u32> {
    let upstream = version
        .trim()
        .split_once(':')
        .map_or(version.trim(), |(_, v)| v);
    upstream.split(['.', '-']).next()?.parse().ok()
}

fn package_source(package: &Package, path: &str) -> Evidence {
    let mut evidence = at(path, (package.line != 0).then_some(package.line));
    evidence.package = Some(package.name.clone());
    evidence
}

fn highest_series<'a>(drivers: impl IntoIterator<Item = &'a Package>, path: &str) -> Option<Value> {
    drivers
        .into_iter()
        .filter_map(|p| Some((p, series(p.recorded_version()?)?)))
        .max_by_key(|&(_, number)| number)
        .map(|(p, number)| {
            Value::new(
                number,
                package_source(p, path).with_note(format!("NVIDIA driver series {number}")),
            )
        })
}

pub(super) struct Nvidia {
    pub selected: Option<Evidence>,
    pub series: Option<Value>,
    pub modeset: Option<Value>,
    pub preserve: Option<Value>,
    pub notifiers: Option<Value>,
    pub distro: Distro,
}

impl Nvidia {
    pub(super) fn read(inputs: &Inputs, live: bool, loaded: bool) -> Result<Self, CheckError> {
        let fs = &inputs.fs;
        let mut result = Self {
            selected: None,
            series: None,
            modeset: None,
            preserve: None,
            notifiers: None,
            distro: Distro::Unknown,
        };
        if live && !loaded {
            return Ok(result);
        }
        result.distro = Distro::read(fs)?;
        let drivers: Vec<_> = inputs
            .packages
            .iter()
            .filter(|p| is_driver(p, inputs.system, result.distro))
            .collect();
        if !live && drivers.is_empty() {
            return Ok(result);
        }
        let config = Config::read(fs)?;
        let database = match inputs.system {
            PackageSystem::Dpkg => dpkg::STATUS,
            PackageSystem::Rpm => {
                doctor_core::rpmdb::locate(fs)?.unwrap_or(doctor_core::rpmdb::PATHS[0])
            }
        };
        if !live
            && config.nouveau
            && !config.nvidia_blacklisted
            && !fs
                .read_to_string(PRIME)?
                .is_some_and(|text| text.trim() == "off")
        {
            result.selected = drivers.first().map(|p| {
                package_source(p, database).with_note("NVIDIA driver selected for the offline root")
            });
        }
        if !live && result.selected.is_none() {
            return Ok(result);
        }
        result.series = match if live {
            fs.read_to_string(VERSION)?
        } else {
            None
        } {
            Some(text) => series(&text).map(|n| {
                Value::new(
                    n,
                    Evidence::file(VERSION).with_note(format!("NVIDIA driver series {n}")),
                )
            }),
            None => highest_series(drivers, database),
        };
        result.modeset = match if live {
            fs.read_to_string(MODESET_FILE)?
        } else {
            None
        } {
            Some(text) => match text.trim() {
                "Y" => Some(1),
                "N" => Some(0),
                _ => None,
            }
            .map(|n| {
                Value::new(
                    n,
                    Evidence::file(MODESET_FILE).with_note(format!("modeset={n}")),
                )
            }),
            None => config
                .options
                .get(&Parameter::Modeset)
                .cloned()
                .or_else(|| {
                    let series = result.series.as_ref()?;
                    Some(series.driver_default("modeset", u32::from(series.number >= 595)))
                }),
        };
        let params = if live {
            fs.read_to_string(PARAMS)?
        } else {
            None
        };
        let effective = |param: Parameter, default: fn(u32) -> u32| {
            let configured = || config.options.get(&param).cloned();
            let series_default = || {
                let series = result.series.as_ref()?;
                Some(series.driver_default(param.name(), default(series.number)))
            };
            params
                .as_deref()
                .and_then(|text| read_param(text, param))
                .or_else(configured)
                .or_else(series_default)
        };
        result.preserve = effective(Parameter::Preserve, |n| if n >= 595 { 2 } else { 0 });
        result.notifiers = effective(Parameter::Notifiers, |n| u32::from(n >= 615));
        Ok(result)
    }
}

pub(super) fn old_refusal(modules: &str) -> Option<(&'static str, Evidence)> {
    for (index, line) in modules.lines().enumerate() {
        let driver = if line.starts_with("nvidia ") {
            "the proprietary NVIDIA driver"
        } else if line.contains("fglrx") {
            "the legacy AMD fglrx driver"
        } else {
            continue;
        };
        return Some((
            driver,
            at(MODULES, Some(index as u32 + 1)).with_note(format!("{driver} is listed")),
        ));
    }
    None
}

pub(super) fn evdi(modules: Option<&str>, fs: &RootFs) -> Result<Option<Evidence>, FsError> {
    if let Some(index) =
        modules.and_then(|text| text.lines().position(|line| line.starts_with("evdi ")))
    {
        return Ok(Some(
            at(MODULES, Some(index as u32 + 1)).with_note("The evdi module is listed"),
        ));
    }
    Ok((fs.kind("/sys/module/evdi")? == FileKind::Dir)
        .then(|| Evidence::file("/sys/module/evdi").with_note("The evdi module is present")))
}

fn read_param(text: &str, param: Parameter) -> Option<Value> {
    text.lines().enumerate().find_map(|(index, line)| {
        let (name, raw) = line.split_once(':')?;
        if name.trim() != param.name() {
            return None;
        }
        let number = raw.trim().parse().ok()?;
        let evidence = at(PARAMS, Some(index as u32 + 1)).with_note(format!("{name}={number}"));
        Some(Value::new(number, evidence))
    })
}

pub(super) struct SwayBinary {
    pub rule: Rule,
    pub sync: bool,
}

impl SwayBinary {
    pub(super) fn read(fs: &RootFs) -> Result<Self, CheckError> {
        let [old, displaylink, drm, sync] = markers(
            fs,
            SWAY_BIN,
            [OLD_MARKER, DISPLAYLINK_MARKER, DRM_MARKER, SWAY_SYNC],
        )?
        .unwrap_or([false; 4]);
        let rule = if old {
            Rule::Old
        } else if displaylink && drm {
            Rule::Drm
        } else {
            Rule::Fallback
        };
        Ok(Self { rule, sync })
    }
}

pub(super) fn xwayland_sync(fs: &RootFs) -> Result<Option<bool>, CheckError> {
    Ok(markers(fs, XWAYLAND_BIN, [XWAYLAND_SYNC])?.map(|[sync]| sync))
}

pub(super) fn card_drivers(fs: &RootFs) -> Result<Vec<Option<String>>, FsError> {
    fs.read_dir("/sys/class/drm")?
        .into_iter()
        .filter(|name| numbered_drm_entry(name, "card"))
        .map(|name| {
            let link = format!("/sys/class/drm/{name}/device/driver");
            if !fs.is_link(&link)? {
                return Ok(None);
            }
            Ok(fs.canonical(&link)?.and_then(|path| {
                path.file_name()
                    .and_then(|name| name.to_str())
                    .map(str::to_owned)
            }))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use doctor_core::Context;
    use doctor_core::testutil::{Rpm, TempTree, rpm_database};

    use super::*;

    fn modeset(config: &Config) -> &Value {
        &config.options[&Parameter::Modeset]
    }

    #[test]
    fn modprobe_prefers_higher_priority_directories_before_sorting_files() {
        let tree = TempTree::new();
        tree.file("/usr/lib/modprobe.d/31-display.conf", "blacklist nvidia\n")
            .file(
                "/etc/modprobe.d/31-display.conf",
                "alias nouveau off\noptions nvidia-drm modeset=0\n",
            )
            .file(
                "/usr/local/lib/modprobe.d/43-adapter.conf",
                "options nvidia_current_drm modeset=T\n",
            )
            .file(
                "/etc/alternatives/graphics-module-options",
                "# local\noptions nvidia-current-drm modeset=f\n",
            )
            .link(
                "/run/modprobe.d/67-selected.conf",
                "/etc/alternatives/graphics-module-options",
            )
            .file(
                "/etc/modprobe.d/87-ignored.conf",
                "options nvidia_drm modeset=maybe\n",
            );
        let fs = RootFs::new(tree.root()).unwrap();
        let config = Config::read(&fs).unwrap();
        assert!(config.nouveau);
        assert!(!config.nvidia_blacklisted);
        let value = modeset(&config);
        assert_eq!(value.number, 0);
        assert_eq!(
            value.evidence.path.as_deref(),
            Some("/run/modprobe.d/67-selected.conf")
        );
        assert_eq!(value.evidence.line, Some(2));
    }

    #[test]
    fn boot_sources_override_modprobe_and_grub_assignments_replace_values() {
        let tree = TempTree::new();
        tree.file("/etc/modprobe.d/29-driver.conf", "options nvidia_drm modeset=f\n")
            .file(GRUB, "GRUB_CMDLINE_LINUX=\"modprobe.blacklist=nouveau nvidia-drm.modeset=0\"\nGRUB_CMDLINE_LINUX_DEFAULT=\"nvidia_drm.modeset=0\"\n")
            .file("/etc/default/grub.d/32-quiet.cfg", "GRUB_CMDLINE_LINUX=\"quiet\"\n")
            .file("/etc/default/grub.d/71-workstation.cfg", "GRUB_CMDLINE_LINUX_DEFAULT=\"nvidia-current-drm.modeset\"\n");
        let fs = RootFs::new(tree.root()).unwrap();
        let config = Config::read(&fs).unwrap();
        assert!(!config.nouveau);
        assert_eq!(modeset(&config).number, 1);

        tree.file(CMDLINE, "quiet\nnvidia-drm.modeset=0\n");
        let config = Config::read(&fs).unwrap();
        assert_eq!(modeset(&config).number, 0);
        assert_eq!(modeset(&config).evidence.line, Some(2));

        tree.file(
            "/boot/loader/entries/76-console.conf",
            "title Local\noptions nvidia_drm.modeset=on\n",
        )
        .file(
            "/boot/loader/entries/26-distribution.conf",
            "options nvidia_drm.modeset=0\n",
        );
        let config = Config::read(&fs).unwrap();
        assert_eq!(modeset(&config).number, 1);
        assert_eq!(
            modeset(&config).evidence.path.as_deref(),
            Some("/boot/loader/entries/76-console.conf")
        );
    }

    #[test]
    fn invalid_module_options_leave_the_previous_boolean_value() {
        for value in ["1", "y", "Y", "t", "T", "on", "oN", "On", "ON"] {
            assert_eq!(boolean(value), Some(1), "{value}");
        }
        for value in ["0", "n", "N", "f", "F", "of", "oF", "Of", "OF"] {
            assert_eq!(boolean(value), Some(0), "{value}");
        }
        let mut config = Config::default();
        let source = Evidence::file(GRUB);
        config.command_line(
            "nvidia.unused=1 nvidia-drm.modeset nvidia-drm.modeset=3",
            &source,
        );
        assert_eq!(modeset(&config).number, 1);
    }

    #[test]
    fn package_series_order_uses_upstream_versions() {
        let packages = dpkg::parse_status(
            "Package: nvidia-driver-582\nVersion: 582.47-4\n\n\
             Package: nvidia-kernel-common-559\nVersion: 5:559.26-2\n\n\
             Package: nvidia-dkms-623\nVersion: 3:623.41-1\n",
        );
        let highest = highest_series(&packages, dpkg::STATUS).unwrap();
        assert_eq!(highest.number, 623);
        assert_eq!(highest.evidence.line, Some(7));
        assert_eq!(highest.evidence.package.as_deref(), Some("nvidia-dkms-623"));
    }

    #[test]
    fn the_sway_refusal_rule_depends_on_which_strings_the_binary_contains() {
        let tree = TempTree::new();
        let fs = RootFs::new(tree.root()).unwrap();
        tree.file(SWAY_BIN, DISPLAYLINK_MARKER);
        assert_eq!(SwayBinary::read(&fs).unwrap().rule, Rule::Fallback);
        tree.file(SWAY_BIN, [DISPLAYLINK_MARKER, DRM_MARKER].concat());
        assert_eq!(SwayBinary::read(&fs).unwrap().rule, Rule::Drm);
        tree.file(
            SWAY_BIN,
            [DISPLAYLINK_MARKER, DRM_MARKER, OLD_MARKER].concat(),
        );
        assert_eq!(SwayBinary::read(&fs).unwrap().rule, Rule::Old);
        assert_eq!(
            old_refusal("other 43 fglrx\nnvidia 18\n").unwrap().1.line,
            Some(1)
        );
    }

    #[test]
    fn drm_card_driver_links_resolve_relative_to_the_inspected_root() {
        let tree = TempTree::new();
        tree.dir("/sys/bus/pci/drivers/nvidia")
            .link(
                "/sys/class/drm/card2/device/driver",
                "/sys/bus/pci/drivers/nvidia",
            )
            .link(
                "/sys/class/drm/card7/device/driver",
                "/sys/bus/pci/drivers/absent",
            )
            .link(
                "/sys/class/drm/card2-DP-4/device/driver",
                "/sys/bus/pci/drivers/nvidia",
            );
        let fs = RootFs::new(tree.root()).unwrap();
        assert_eq!(card_drivers(&fs).unwrap(), [Some("nvidia".into()), None]);
    }

    #[test]
    fn an_unknown_driver_series_does_not_supply_defaults() {
        let tree = TempTree::new();
        tree.file(MODULES, "nvidia 128 2 - Live\n");
        let fs = RootFs::new(tree.root()).unwrap();
        let inputs = Inputs::read(&Context::new(fs)).unwrap();
        let driver = Nvidia::read(&inputs, true, true).unwrap();
        assert!(driver.series.is_none() && driver.modeset.is_none());
        assert!(driver.preserve.is_none() && driver.notifiers.is_none());

        tree.file(MODESET_FILE, "N\n");
        let driver = Nvidia::read(&inputs, true, true).unwrap();
        assert!(driver.series.is_none());
        assert_eq!(driver.modeset.unwrap().number, 0);
    }

    #[test]
    fn the_rpm_database_supplies_the_highest_driver_series_without_its_epoch() {
        let tree = TempTree::new();
        let database = "/usr/lib/sysimage/rpm/rpmdb.sqlite";
        let packages = [
            Rpm {
                version: "573.18".into(),
                epoch: Some(14),
                ..Rpm::new("akmod-nvidia")
            },
            Rpm {
                version: "606.28".into(),
                epoch: Some(2),
                ..Rpm::new("xorg-x11-drv-nvidia")
            },
            Rpm {
                version: "631.71".into(),
                ..Rpm::new("xorg-x11-drv-nvidia-libs")
            },
        ];
        tree.file(database, rpm_database(&packages))
            .file("/etc/os-release", "ID=fedora\n")
            .file(CMDLINE, "quiet modprobe.blacklist=nouveau,snd_dummy\n");
        let inputs = Inputs::read(&Context::new(RootFs::new(tree.root()).unwrap())).unwrap();
        assert_eq!(inputs.system, PackageSystem::Rpm);
        let driver = Nvidia::read(&inputs, false, false).unwrap();
        assert_eq!(driver.distro, Distro::Fedora);
        let series = driver.series.unwrap();
        assert_eq!(series.number, 606);
        assert_eq!(series.evidence.path.as_deref(), Some(database));
        assert_eq!(
            series.evidence.package.as_deref(),
            Some("xorg-x11-drv-nvidia")
        );
        assert_eq!(series.evidence.line, None);
        tree.file(VERSION, "587.76\n");
        let series = Nvidia::read(&inputs, true, true).unwrap().series.unwrap();
        assert_eq!(series.number, 587);
        assert_eq!(series.evidence.path.as_deref(), Some(VERSION));
    }

    #[test]
    fn the_module_source_precedence_applies_to_all_three_parameters() {
        let tree = TempTree::new();
        let modprobe = "/etc/modprobe.d/workstation.conf";
        let entry = "/boot/loader/entries/workstation.conf";
        tree.file("/usr/lib/modprobe.d/workstation.conf", "options nvidia NVreg_UseKernelSuspendNotifiers=1\n")
            .file(modprobe, "options nvidia-current-drm modeset=n\noptions nvidia_current NVreg_PreserveVideoMemoryAllocations=1 NVreg_UseKernelSuspendNotifiers=0\n");
        let fs = RootFs::new(tree.root()).unwrap();
        let inputs = Inputs::read(&Context::new(fs)).unwrap();
        let read = |expected| {
            let driver = Nvidia::read(&inputs, true, true).unwrap();
            let resolved = [driver.modeset, driver.preserve, driver.notifiers];
            for (value, (number, path, line)) in resolved.into_iter().zip(expected) {
                let value = value.unwrap();
                assert_eq!(value.number, number);
                assert_eq!(value.evidence.path.as_deref(), Some(path));
                assert_eq!(value.evidence.line, line);
            }
        };
        read([
            (0, modprobe, Some(1)),
            (1, modprobe, Some(2)),
            (0, modprobe, Some(2)),
        ]);

        tree.file(GRUB, "GRUB_CMDLINE_LINUX=\"nvidia-drm.modeset=1 nvidia.NVreg_PreserveVideoMemoryAllocations=0 nvidia.NVreg_UseKernelSuspendNotifiers=1\"\n");
        read([(1, GRUB, Some(1)), (0, GRUB, Some(1)), (1, GRUB, Some(1))]);

        tree.file(CMDLINE, "quiet\nnvidia_drm.modeset=0 nvidia.NVreg_PreserveVideoMemoryAllocations=1 nvidia.NVreg_UseKernelSuspendNotifiers=0\n");
        read([
            (0, CMDLINE, Some(2)),
            (1, CMDLINE, Some(2)),
            (0, CMDLINE, Some(2)),
        ]);

        tree.file(entry, "title Workstation\noptions nvidia-drm.modeset=1 nvidia.NVreg_PreserveVideoMemoryAllocations=0 nvidia.NVreg_UseKernelSuspendNotifiers=1\n");
        read([
            (1, entry, Some(2)),
            (0, entry, Some(2)),
            (1, entry, Some(2)),
        ]);

        tree.file(MODESET_FILE, "N\n").file(
            PARAMS,
            "PreserveVideoMemoryAllocations: 1\nUseKernelSuspendNotifiers: 0\n",
        );
        read([
            (0, MODESET_FILE, None),
            (1, PARAMS, Some(1)),
            (0, PARAMS, Some(2)),
        ]);
    }

    #[test]
    fn the_driver_series_sets_defaults_until_live_or_configured_values_exist() {
        let tree = TempTree::new();
        let inputs = Inputs::read(&Context::new(RootFs::new(tree.root()).unwrap())).unwrap();
        for (version, expected) in [
            ("594.71\n", [0, 0, 0]),
            ("595.27\n", [1, 2, 0]),
            ("614.81\n", [1, 2, 0]),
            ("615.19\n", [1, 2, 1]),
        ] {
            tree.file(VERSION, version);
            let driver = Nvidia::read(&inputs, true, true).unwrap();
            let values = [driver.modeset, driver.preserve, driver.notifiers];
            for (value, number) in values.into_iter().zip(expected) {
                let value = value.unwrap();
                assert_eq!(value.number, number, "{version}");
                assert_eq!(value.evidence.path.as_deref(), Some(VERSION));
                assert!(
                    value
                        .evidence
                        .note
                        .as_deref()
                        .unwrap()
                        .contains("built-in driver default")
                );
            }
        }
    }

    #[test]
    fn an_offline_driver_requires_selection_and_is_not_proved_by_sysfs() {
        let tree = TempTree::new();
        tree.file("/etc/os-release", "ID=debian\n")
            .file(dpkg::STATUS, "Package: nvidia-kernel-support\nStatus: install ok installed\nVersion: 4:589.23-2\n\nPackage: nvidia-driver\nStatus: install ok installed\nVersion: 2:607.36-1\n\nPackage: nvidia-driver-999\nStatus: deinstall ok config-files\nVersion: 999.1\n")
            .file(VERSION, "645.18\n");
        let inputs = Inputs::read(&Context::new(RootFs::new(tree.root()).unwrap())).unwrap();
        let config = "/etc/modprobe.d/display-policy.conf";
        let offline = || Nvidia::read(&inputs, false, false).unwrap();
        assert!(offline().series.is_none());
        tree.file(config, "blacklist nouveau\nblacklist nvidia_current\n");
        assert!(offline().series.is_none());
        tree.file(config, "blacklist nouveau\n")
            .file(PRIME, "off\n");
        assert!(offline().series.is_none());
        tree.file(PRIME, "on\n");
        let series = offline().series.unwrap();
        assert_eq!(series.number, 607);
        assert_eq!(series.evidence.package.as_deref(), Some("nvidia-driver"));
        assert!(Nvidia::read(&inputs, true, false).unwrap().series.is_none());
    }
}
