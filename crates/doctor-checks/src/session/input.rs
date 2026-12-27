//! INPUT-001: an Xorg driver takes the touchpad from libinput.

use doctor_core::{CheckError, Finding, Session, Severity};

use super::{Synaptics, World, at, finding};
use crate::input::parse::xorg_sources;
use crate::packager::Packager;

const DRIVERS: [(&str, &str); 2] = [
    ("synaptics", "xserver-xorg-input-synaptics"),
    ("evdev", "xserver-xorg-input-evdev"),
];

fn touchpad_drivers(text: &str) -> impl Iterator<Item = (String, u32)> + '_ {
    let mut in_class = false;
    let mut touchpad = false;
    let mut driver = None;
    text.lines().enumerate().filter_map(move |(i, raw)| {
        let line = raw.split('#').next().unwrap_or_default();
        let mut words = line.split_whitespace();
        let key = words.next()?.to_ascii_lowercase();
        let value = words
            .next()
            .unwrap_or_default()
            .trim_matches('"')
            .to_ascii_lowercase();
        match key.as_str() {
            "section" => {
                in_class = value == "inputclass";
                touchpad = false;
                driver = None;
            }
            "endsection" if in_class => {
                in_class = false;
                if touchpad {
                    return driver.take();
                }
            }
            "matchistouchpad" if in_class => {
                touchpad = matches!(value.as_str(), "on" | "true" | "yes" | "1");
            }
            "driver" if in_class && !value.is_empty() => driver = Some((value, i as u32 + 1)),
            _ => {}
        }
        None
    })
}

/// INPUT-001.
pub(super) fn synaptics(world: &World) -> Result<Vec<Finding>, CheckError> {
    let fs = &world.inputs.fs;
    let packager = Packager(world.inputs.system);
    if !world.models.iter().any(|m| m.spec.session == Session::I3)
        || !DRIVERS
            .iter()
            .any(|(_, package)| world.inputs.is_installed(packager.name(package)))
    {
        return Ok(Vec::new());
    }
    let mut libinput = None;
    let mut last = None;
    for path in xorg_sources(fs)? {
        let text = fs.read_to_string(&path)?.unwrap_or_default();
        for (driver, line) in touchpad_drivers(&text) {
            if driver == "libinput" {
                libinput = Some(path.clone());
            }
            last = Some((path.clone(), driver, line));
        }
    }
    let Some((path, driver, line)) = last else {
        return Ok(Vec::new());
    };
    let Some((_, package)) = DRIVERS.iter().find(|(name, _)| *name == driver) else {
        return Ok(Vec::new());
    };
    let package = packager.name(package);
    let after = libinput.map(|l| format!(" after {l}")).unwrap_or_default();
    let swipe = if world.inputs.is_installed("regolith-i3-touchpad-gestures") {
        ". Swipes from regolith-i3-touchpad-gestures also fail in the i3 session because the handler needs libinput"
    } else {
        ""
    };
    let reason = if world.inputs.is_installed(package) {
        format!(
            "{package} is installed and {path} sorts{after}, so the {driver} driver takes the touchpad"
        )
    } else {
        format!("{path} selects the {driver} driver for the touchpad")
    };
    Ok(vec![finding(
        Synaptics::ID,
        Severity::Warning,
        &[Session::I3],
        format!("{reason} in the i3 session and the touchpad settings do nothing{swipe}"),
        vec![at(&path, Some(line))],
        Synaptics::FIX_CLASS,
        if world.inputs.is_installed(package) {
            format!(
                "Remove {package} (`{}`) unless you rely on {driver} settings.",
                packager.remove(package)
            )
        } else {
            format!("Review the touchpad Driver in {path}.")
        },
    )])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uses_the_last_driver_in_a_matching_touchpad_class() {
        let text = r#"Section "InputClass"
MatchIsTouchpad "YES"
Driver "libinput"
EndSection
Section "InputClass"
MatchIsTouchpad "1"
Driver "evdev"
EndSection
Section "InputClass"
MatchIsTouchpad "true"
EndSection
Section "InputClass"
MatchIsTouchpad "off"
Driver "synaptics"
EndSection"#;
        assert_eq!(touchpad_drivers(text).last(), Some(("evdev".into(), 7)));
    }
}
