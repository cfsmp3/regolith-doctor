//! Backlights and writable brightness files on the inspected system.

use std::path::{Path, PathBuf};

use doctor_core::session::{Account, join};
use doctor_core::{Evidence, FileKind, FsError, RootFs};

use crate::wm::lid::built_in_panel;

pub(super) const BACKLIGHT: &str = "/sys/class/backlight";
pub(super) const LEDS: &str = "/sys/class/leds";
const DRM: &str = "/sys/class/drm";

pub(super) struct Device {
    pub name: String,
    pub path: String,
    pub kind: String,
    pub max: u64,
    devpath: PathBuf,
    connector: Option<String>,
    enabled: Option<String>,
}

fn trimmed(fs: &RootFs, path: &str) -> Result<Option<String>, FsError> {
    Ok(fs.read_to_string(path)?.map(|text| text.trim().to_owned()))
}

pub(super) fn number(text: &str) -> Option<u64> {
    text.trim().parse().ok()
}

/// An LED for which the driver exposes a usable maximum.
pub(in crate::power) struct Led {
    pub name: String,
    pub path: String,
    pub max: u64,
}

fn led_names(fs: &RootFs) -> Result<Vec<String>, FsError> {
    fs.read_dir(LEDS)
}

impl Led {
    pub fn read_all(fs: &RootFs) -> Result<Vec<Self>, FsError> {
        Ok(led_names(fs)?
            .into_iter()
            .filter_map(|name| {
                let path = join(LEDS, &name);
                let text = fs.read_to_string(join(&path, "max_brightness")).ok()??;
                let max = number(&text)?;
                Some(Self { name, path, max })
            })
            .collect())
    }

    pub fn evidence(&self) -> Evidence {
        Evidence::file(&self.path).with_note(format!("{} (max {})", self.name, self.max))
    }
}

fn connector(name: &str) -> Option<&str> {
    let (card, connector) = name.strip_prefix("card")?.split_once('-')?;
    (!card.is_empty() && card.bytes().all(|byte| byte.is_ascii_digit()) && !connector.is_empty())
        .then_some(connector)
}

impl Device {
    fn read(fs: &RootFs, name: String) -> Result<Option<Self>, FsError> {
        let path = join(BACKLIGHT, &name);
        let Some(max) = trimmed(fs, &join(&path, "max_brightness"))?.and_then(|text| number(&text))
        else {
            return Ok(None);
        };
        let Some(target) = fs.canonical(&path)? else {
            return Ok(None);
        };
        let devpath = target.strip_prefix("/sys").unwrap_or(&target).to_owned();
        let kind = trimmed(fs, &join(&path, "type"))?.unwrap_or_else(|| "unknown".to_owned());
        let parent = join(&path, "device");
        let enabled = trimmed(fs, &join(&parent, "enabled"))?;
        let mut drm_connector = None;
        if fs
            .link_target(join(&parent, "subsystem"))?
            .is_some_and(|target| target.ends_with("drm"))
        {
            if let Some(parent) = fs.canonical(&parent)? {
                if let Some(name) = parent
                    .file_name()
                    .and_then(|name| name.to_str())
                    .filter(|name| connector(name).is_some())
                {
                    drm_connector = Some(name.to_owned());
                }
            }
        }
        Ok(Some(Self {
            name,
            path,
            kind,
            max,
            devpath,
            connector: drm_connector,
            enabled,
        }))
    }

    pub fn raw(&self) -> bool {
        self.kind == "raw"
    }

    fn rank(&self) -> u8 {
        match self.kind.as_str() {
            "firmware" => 0,
            "platform" => 1,
            "raw" => 2,
            _ => 3,
        }
    }

    pub fn disabled_raw(&self) -> bool {
        self.raw()
            && self
                .enabled
                .as_deref()
                .is_some_and(|state| state != "enabled")
    }

    pub fn evidence(&self) -> Evidence {
        let connector = self.connector.as_deref().unwrap_or("no connector");
        Evidence::file(&self.path).with_note(format!(
            "{} ({}, max {}, {connector})",
            self.name, self.kind, self.max
        ))
    }
}

#[derive(Default)]
pub(super) struct Devices {
    pub backlights: Vec<Device>,
    pub leds: Vec<String>,
}

impl Devices {
    pub fn read(fs: &RootFs) -> Result<Self, FsError> {
        let mut backlights = Vec::new();
        for name in fs.read_dir(BACKLIGHT)? {
            if let Some(device) = Device::read(fs, name)? {
                backlights.push(device);
            }
        }
        Ok(Self {
            backlights,
            leds: led_names(fs)?,
        })
    }

    pub fn light(&self, target: Option<&str>) -> Vec<&Device> {
        match target {
            Some(name) => self
                .backlights
                .iter()
                .filter(|device| device.name == name)
                .collect(),
            None => {
                let max = self.backlights.iter().map(|device| device.max).max();
                self.backlights
                    .iter()
                    .filter(|device| Some(device.max) == max)
                    .collect()
            }
        }
    }

    pub fn gsd(&self) -> Option<&Device> {
        self.x11(|device| device.enabled.as_deref() == Some("enabled"))
    }

    pub fn flashback(&self, fs: &RootFs) -> Result<Option<&Device>, FsError> {
        let mut panels = Vec::new();
        for name in fs.read_dir(DRM)? {
            if let Some(panel) = connector(&name) {
                if built_in_panel(panel)
                    && trimmed(fs, &join(&join(DRM, &name), "enabled"))?.as_deref()
                        == Some("enabled")
                {
                    panels.push(panel.to_owned());
                }
            }
        }
        if panels.is_empty() {
            return Ok(None);
        }
        Ok(self.x11(|device| {
            device.enabled.as_deref() == Some("enabled")
                && device
                    .connector
                    .as_deref()
                    .and_then(connector)
                    .is_some_and(|panel| panels.iter().any(|name| name == panel))
        }))
    }

    fn x11(&self, preferred_raw: impl Fn(&Device) -> bool) -> Option<&Device> {
        self.backlights
            .iter()
            .filter(|device| device.rank() < 3)
            .min_by(|a, b| {
                let rank =
                    |device: &Device| (device.rank(), device.raw() && !preferred_raw(device));
                rank(a)
                    .cmp(&rank(b))
                    .then_with(|| components(&a.devpath).cmp(components(&b.devpath)))
            })
    }

    pub fn powerd(&self) -> Option<&Device> {
        self.backlights
            .iter()
            .filter(|device| device.max > 0)
            .min_by_key(|device| (device.rank(), device.name.as_str()))
    }
}

fn components(path: &Path) -> impl Iterator<Item = &[u8]> {
    path.components()
        .map(|part| part.as_os_str().as_encoded_bytes())
}

pub(in crate::power) fn writable<'a>(
    fs: &RootFs,
    account: &Account,
    paths: impl IntoIterator<Item = &'a str>,
) -> Result<bool, FsError> {
    for path in paths {
        let Some((stat, uid, gid)) = fs.stat_with_owner(join(path, "brightness"))? else {
            continue;
        };
        if stat.kind != FileKind::File {
            continue;
        }
        let mask = if account.uid == uid {
            0o200
        } else if account.gids.contains(&gid) {
            0o020
        } else {
            0o002
        };
        if stat.mode & mask != 0 {
            return Ok(true);
        }
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use std::fs::{Permissions, set_permissions};
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    use doctor_core::testutil::TempTree;

    use super::*;

    #[test]
    fn devices_ignore_invalid_maxima_but_keep_unknown_types() {
        let tree = TempTree::new();
        tree.file("/sys/class/backlight/invalid/max_brightness", "high")
            .file("/sys/class/backlight/zero/max_brightness", "0")
            .file("/sys/class/backlight/unknown/max_brightness", " 200\n")
            .link("/sys/class/backlight/missing", "/sys/devices/missing")
            .dir("/sys/class/leds/kbd");
        let fs = RootFs::new(tree.root()).unwrap();
        let devices = Devices::read(&fs).unwrap();
        assert_eq!(devices.backlights.len(), 2);
        assert_eq!(devices.leds, ["kbd"]);
        assert!(devices.gsd().is_none());
        assert_eq!(devices.powerd().unwrap().name, "unknown");
        assert_eq!(devices.powerd().unwrap().kind, "unknown");
        assert_eq!(devices.light(None)[0].max, 200);
        assert_eq!(devices.light(Some("zero"))[0].max, 0);
        assert!(devices.light(Some("missing")).is_empty());
    }

    #[test]
    fn led_inventory_reads_valid_maxima_through_sysfs_links() {
        let tree = TempTree::new();
        tree.file("/sys/devices/keyboard/max_brightness", " 12\n")
            .link("/sys/class/leds/kbd", "/sys/devices/keyboard")
            .file("/sys/class/leds/invalid/max_brightness", "high")
            .dir("/sys/class/leds/missing")
            .link("/sys/class/leds/loop/max_brightness", "max_brightness");
        let fs = RootFs::new(tree.root()).unwrap();
        let leds = Led::read_all(&fs).unwrap();
        assert_eq!(leds.len(), 1);
        assert_eq!(leds[0].name, "kbd");
        assert_eq!(leds[0].max, 12);
        assert_eq!(
            leds[0].evidence(),
            Evidence::file("/sys/class/leds/kbd").with_note("kbd (max 12)")
        );
        assert!(fs.read("/sys/class/leds/loop/max_brightness").is_err());
        assert_eq!(number("0"), Some(0));
        assert_eq!(number("-1"), None);
    }

    #[test]
    fn access_uses_the_session_accounts_owner_group_or_other_bit() {
        let tree = TempTree::new();
        tree.dir("/directory/brightness")
            .file("/panel/brightness", "50");
        let fs = RootFs::new(tree.root()).unwrap();
        let path = tree.path("/panel/brightness");
        let owner = path.metadata().unwrap();
        let accounts = [
            Account {
                uid: owner.uid(),
                gids: vec![owner.gid()],
            },
            Account {
                uid: owner.uid().wrapping_add(1),
                gids: vec![owner.gid()],
            },
            Account {
                uid: owner.uid().wrapping_add(1),
                gids: vec![],
            },
        ];
        for (mode, expected) in [
            (0o644, [true, false, false]),
            (0o466, [false, true, true]),
            (0o464, [false, true, false]),
            (0o446, [false, false, true]),
        ] {
            set_permissions(&path, Permissions::from_mode(mode)).unwrap();
            for (account, expected) in accounts.iter().zip(expected) {
                assert_eq!(
                    writable(&fs, account, ["/missing", "/directory", "/panel"]).unwrap(),
                    expected,
                    "{mode:o}"
                );
            }
        }
    }
}
