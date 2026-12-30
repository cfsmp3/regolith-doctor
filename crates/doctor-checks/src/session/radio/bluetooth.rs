//! Bluetooth power policy, persisted soft blocks and physical blocks.

use std::cmp::Ordering;

use doctor_core::session::{desktop::KeyFile, join};
use doctor_core::{CheckError, Evidence, FileKind, Finding, FixClass, FsError, RootFs, Severity};

use crate::power::units::links_to_null;
use crate::session::launcher_pages;
use crate::session::{BluetoothPower, World};

use super::{entries, finding, switches, version_order};

const ADAPTERS: &str = "/sys/class/bluetooth";
const CONFIG: &str = "/etc/bluetooth/main.conf";
const DAEMON: &str = "/usr/libexec/bluetooth/bluetoothd";
const STATE: &str = "/var/lib/systemd/rfkill";
const RESTORE_UNITS: [&str; 2] = ["systemd-rfkill.service", "systemd-rfkill.socket"];

pub(super) fn system_mask(fs: &RootFs, unit: &str) -> Result<bool, FsError> {
    for dir in [
        "/etc/systemd/system",
        "/run/systemd/system",
        "/usr/local/lib/systemd/system",
        "/usr/lib/systemd/system",
        "/lib/systemd/system",
    ] {
        let path = join(dir, unit);
        if links_to_null(fs, &path)? {
            return Ok(true);
        }
        if fs.kind(&path)? == FileKind::File {
            return Ok(fs.read(&path)?.is_some_and(|bytes| bytes.is_empty()));
        }
    }
    Ok(false)
}

fn auto_enable(world: &World) -> Result<Option<Evidence>, FsError> {
    let inputs = &world.inputs;
    let path = Evidence::file(CONFIG);
    let policy = match inputs.fs.read(CONFIG)? {
        Some(bytes) => KeyFile::parse_group(&bytes, "Policy"),
        None if version_order(inputs, "bluez", "5.77") == Some(Ordering::Less) => {
            let version = &inputs.installed["bluez"];
            return Ok(Some(path.with_note(format!(
                "Missing main.conf on installed BlueZ {version} (before 5.77)"
            ))));
        }
        None => return Ok(None),
    };
    if !policy.valid {
        return Ok(None);
    }
    Ok(policy
        .get("AutoEnable")
        .filter(|entry| entry.value.trim_end() == "false")
        .map(|entry| {
            path.at_line(entry.line)
                .with_note("[Policy] AutoEnable=false")
        }))
}

fn saved_state(fs: &RootFs) -> Result<Vec<Evidence>, FsError> {
    for unit in RESTORE_UNITS {
        if system_mask(fs, unit)? {
            return Ok(Vec::new());
        }
    }
    let mut blocked = Vec::new();
    let mut has_unblocked = false;
    for name in fs.read_dir(STATE)? {
        let path = join(STATE, &name);
        let Some(raw) = fs.read_to_string(&path)? else {
            continue;
        };
        let value = raw.trim();
        match value.to_ascii_lowercase().as_str() {
            "0" | "no" | "false" => has_unblocked = true,
            "1" | "yes" | "true" if name == "bluetooth" || name.ends_with(":bluetooth") => {
                blocked.push(
                    Evidence::file(path).with_note(format!("Saved Bluetooth soft block = {value}")),
                );
            }
            _ => {}
        }
    }
    if !has_unblocked {
        blocked.clear();
    }
    Ok(blocked)
}

pub(in crate::session) fn run(world: &World) -> Result<Vec<Finding>, CheckError> {
    let inputs = &world.inputs;
    let fs = &inputs.fs;
    let adapters = entries(fs, ADAPTERS, "hci")?;
    if adapters.is_empty() {
        return Ok(Vec::new());
    }
    let adapters = adapters.join(", ");
    let mut findings = Vec::new();
    let mut add = |kind: &str, severity, message: &str, evidence: Vec<Evidence>, advice: &str| {
        if !evidence.is_empty() {
            findings.push(
                finding(
                    BluetoothPower::ID,
                    severity,
                    None,
                    kind,
                    format!("Bluetooth adapters {adapters}: {message}"),
                    evidence,
                )
                .with_fix(FixClass::ReportOnly, advice),
            );
        }
    };

    let mut bluez = Vec::new();
    if fs.kind(DAEMON)? != FileKind::File && !inputs.is_installed("bluez") {
        bluez.push(
            Evidence::file(DAEMON).with_note("The bluetoothd binary and bluez package are absent"),
        );
    }
    bluez.extend(launcher_pages::bluetooth_service_problem(world)?);
    add(
        "no-bluez",
        Severity::Warning,
        "BlueZ cannot provide the Bluetooth service.",
        bluez,
        "Check the BlueZ installation and enablement of bluetooth.service.",
    );

    add(
        "not-powered",
        Severity::Warning,
        "BlueZ is configured to leave the adapters unpowered at startup.",
        auto_enable(world)?.into_iter().collect(),
        "Review the [Policy] AutoEnable setting in /etc/bluetooth/main.conf.",
    );

    add(
        "restored-off",
        Severity::Warning,
        "A saved Bluetooth soft block wins over BlueZ AutoEnable until the block is lifted.",
        saved_state(fs)?,
        "Lift the Bluetooth soft block to update the restored state.",
    );

    let hardware = switches(fs)?
        .into_iter()
        .filter(|switch| switch.bluetooth() && switch.hard.as_deref() == Some("1"))
        .map(|switch| {
            let name = switch
                .name
                .as_deref()
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| doctor_core::wm::base_name(&switch.path));
            let soft = switch
                .soft
                .as_deref()
                .map(|v| format!(", soft={v}"))
                .unwrap_or_default();
            Evidence::file(join(&switch.path, "hard"))
                .at_line(1)
                .with_note(format!("{name} (bluetooth): hard=1{soft}"))
        })
        .collect();
    add(
        "hardware",
        Severity::Info,
        "A physical Bluetooth block is on. Radio keys and settings cannot clear it.",
        hardware,
        "Check the hardware radio switch or firmware settings.",
    );
    Ok(findings)
}

#[cfg(test)]
mod tests {
    use doctor_core::testutil::TempTree;

    use super::*;

    #[test]
    fn system_masks_follow_lookup_priority() {
        let unit = "bluetooth.service";
        for dir in [
            "/etc/systemd/system",
            "/run/systemd/system",
            "/usr/local/lib/systemd/system",
            "/usr/lib/systemd/system",
            "/lib/systemd/system",
        ] {
            let tree = TempTree::new();
            let path = join(dir, unit);
            let fs = RootFs::new(tree.root()).unwrap();
            assert!(!system_mask(&fs, unit).unwrap());
            tree.link(&path, "/dev/null");
            assert!(system_mask(&fs, unit).unwrap(), "{path}");
            std::fs::remove_file(tree.path(&path)).unwrap();
            tree.file(&path, "");
            assert!(system_mask(&fs, unit).unwrap(), "{path}");
            tree.file("/etc/systemd/system/bluetooth.service", "[Unit]\n");
            assert!(!system_mask(&fs, unit).unwrap(), "{path}");
        }
    }

    #[test]
    fn saved_blocks_need_an_unblocked_radio_and_unmasked_restore_units() {
        let tree = TempTree::new();
        let fs = RootFs::new(tree.root()).unwrap();
        tree.file(&join(STATE, "bluetooth"), " YES\n")
            .file(&join(STATE, "usb:1:bluetooth"), "true\n")
            .file(&join(STATE, "usb:2:bluetooth"), "1")
            .file(&join(STATE, "wwan"), "1")
            .file(&join(STATE, "unknown"), "blocked")
            .link(&join(STATE, "gone"), "absent");
        assert!(saved_state(&fs).unwrap().is_empty());
        for value in ["0", "no", "FALSE"] {
            tree.file(&join(STATE, "wifi"), value);
            let blocks = saved_state(&fs).unwrap();
            let paths: Vec<_> = blocks
                .iter()
                .filter_map(|source| source.path.as_deref())
                .collect();
            assert_eq!(
                paths,
                [
                    "/var/lib/systemd/rfkill/bluetooth",
                    "/var/lib/systemd/rfkill/usb:1:bluetooth",
                    "/var/lib/systemd/rfkill/usb:2:bluetooth",
                ]
            );
        }
        tree.file("/run/systemd/system/systemd-rfkill.service", "");
        assert!(saved_state(&fs).unwrap().is_empty());
    }
}
