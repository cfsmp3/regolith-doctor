//! INPUT-001: the X server's synaptics driver taking the touchpad from
//! libinput.

use doctor_core::{CheckError, Finding, Session, Severity};

use super::{Synaptics, World, at, finding};
use crate::packager::Packager;

/// Where the drivers' configuration snippets live.
const XORG_CONF_D: &str = "/usr/share/X11/xorg.conf.d";

/// INPUT-001.
pub(super) fn synaptics(world: &World) -> Result<Vec<Finding>, CheckError> {
    let fs = &world.inputs.fs;
    let packager = Packager(world.inputs.system);
    let package = packager.name("xserver-xorg-input-synaptics");
    if !world.models.iter().any(|m| m.spec.session == Session::I3)
        || !world.inputs.is_installed(package)
    {
        return Ok(Vec::new());
    }
    // The last file (by name) whose InputClass section matches touchpads
    // and sets a driver decides which driver gets them.
    let mut last: Option<(String, String, u32)> = None;
    let mut libinput: Option<String> = None;
    for name in fs.read_dir(XORG_CONF_D)? {
        if !name.ends_with(".conf") {
            continue;
        }
        let path = format!("{XORG_CONF_D}/{name}");
        let text = fs.read_to_string(&path)?.unwrap_or_default();
        let mut in_class = false;
        let mut touchpad = false;
        let mut driver: Option<(String, u32)> = None;
        for (i, raw) in text.lines().enumerate() {
            let line = raw.split('#').next().unwrap_or_default().trim();
            let mut words = line.split_whitespace();
            let key = words.next().unwrap_or_default().to_ascii_lowercase();
            let value = words
                .next()
                .unwrap_or_default()
                .trim_matches('"')
                .to_ascii_lowercase();
            match key.as_str() {
                "section" if value == "inputclass" => {
                    in_class = true;
                    touchpad = false;
                    driver = None;
                }
                "endsection" if in_class => {
                    if touchpad {
                        if let Some((d, l)) = driver.take() {
                            if d == "libinput" {
                                libinput = Some(path.clone());
                            }
                            last = Some((path.clone(), d, l));
                        }
                    }
                    in_class = false;
                }
                "matchistouchpad" if in_class => {
                    touchpad = matches!(value.as_str(), "on" | "true" | "yes" | "1");
                }
                "driver" if in_class => driver = Some((value, i as u32 + 1)),
                _ => {}
            }
        }
    }
    let Some((path, driver, line)) = last else {
        return Ok(Vec::new());
    };
    if driver != "synaptics" {
        return Ok(Vec::new());
    }
    let after = libinput.map(|l| format!(" after {l}")).unwrap_or_default();
    Ok(vec![finding(
        Synaptics::ID,
        Severity::Warning,
        &[Session::I3],
        format!(
            "{package} is installed and {path} sorts{after}, so the synaptics driver takes the touchpad in the i3 session and the touchpad settings do nothing"
        ),
        vec![at(&path, Some(line))],
        Synaptics::FIX_CLASS,
        format!(
            "Remove {package} (`{}`) unless you rely on synaptics settings.",
            packager.remove(package)
        ),
    )])
}
