//! Keyboard backlights, their session handlers, and other configured writers.

mod keys;
mod service;
mod writers;

use std::collections::HashSet;

use doctor_core::fix::{Proposal, Repair};
use doctor_core::installed::PackageSystem;
use doctor_core::version::Version;
use doctor_core::wm::{Binding, Config};
use doctor_core::{CheckError, CheckId, Evidence, FixClass, FsError, Session, Severity, rpmdb};

use super::brightness::{devices::Led, marker_evidence};
use super::keys::has_marker;
use super::{Facts, KeyboardLightDevices, finding, units};

pub(super) use keys::pwr022;
pub(super) use service::pwr024;
pub(super) use writers::pwr025;

const UPOWERD: &str = "/usr/libexec/upowerd";
const UPOWER_MASK: &str = "/etc/systemd/system/upower.service";
const COMPOSITE_MARKER: &str = "max brightness not yet available";
const LEGACY_MARKER: &str = "cannot find a keyboard backlight";
const COMPOSITE_VERSION: &str = "1.91.4";

const LOCK_LEDS: [&str; 5] = [
    "::capslock",
    "::numlock",
    "::scrolllock",
    "::compose",
    "::kana",
];
const THINKPAD_INDICATORS: [&str; 13] = [
    "tpacpi::power",
    "tpacpi:orange:batt",
    "tpacpi:green:batt",
    "tpacpi::dock_active",
    "tpacpi::bay_active",
    "tpacpi::dock_batt",
    "tpacpi::unknown_led",
    "tpacpi::standby",
    "tpacpi::dock_status1",
    "tpacpi::dock_status2",
    "tpacpi::lid_logo_dot",
    "tpacpi::unknown_led3",
    "tpacpi::thinkvantage",
];

/// A keyboard LED name, independent of whether a particular UPower can offer it.
pub(super) fn keyboard_name(name: &str) -> bool {
    !LOCK_LEDS.iter().any(|suffix| name.ends_with(suffix))
        && !THINKPAD_INDICATORS.contains(&name)
        && ["kbd", "keyboard", "thinklight", "lp5523:kb"]
            .iter()
            .any(|part| name.contains(part))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Generation {
    Legacy,
    Composite,
}

impl Generation {
    fn offers(self, name: &str) -> bool {
        name.contains("kbd_backlight") || (self == Self::Composite && name.contains("lp5523:kb"))
    }

    fn from_marker(bytes: &[u8]) -> Option<(Self, &'static str)> {
        match (
            has_marker(bytes, COMPOSITE_MARKER),
            has_marker(bytes, LEGACY_MARKER),
        ) {
            (true, false) => Some((Self::Composite, COMPOSITE_MARKER)),
            (false, true) => Some((Self::Legacy, LEGACY_MARKER)),
            _ => None,
        }
    }

    fn from_version(system: PackageSystem, version: &str) -> Self {
        let older = !version.is_empty()
            && match system {
                PackageSystem::Dpkg => Version::parse(version)
                    .ok()
                    .zip(Version::parse(COMPOSITE_VERSION).ok())
                    .is_some_and(|(installed, boundary)| installed < boundary),
                PackageSystem::Rpm => rpmdb::evrcmp(version, COMPOSITE_VERSION).is_lt(),
            };
        if older { Self::Legacy } else { Self::Composite }
    }
}

struct UPower {
    generation: Generation,
    marker: Option<&'static str>,
    installed: bool,
    masked: bool,
}

impl UPower {
    fn read(facts: &Facts) -> Result<Self, FsError> {
        let version = facts.version("upower");
        let marked = facts
            .fs
            .read(UPOWERD)
            .ok()
            .flatten()
            .and_then(|bytes| Generation::from_marker(&bytes));
        let (generation, marker) = match marked {
            Some((generation, marker)) => (generation, Some(marker)),
            None => (
                version.map_or(Generation::Composite, |version| {
                    Generation::from_version(facts.inputs.system, version)
                }),
                None,
            ),
        };
        Ok(Self {
            generation,
            marker,
            installed: version.is_some(),
            masked: units::links_to_null(&facts.fs, UPOWER_MASK)?,
        })
    }

    fn usable(&self) -> bool {
        self.installed && !self.masked
    }
}

struct Backlights {
    leds: Vec<Led>,
    upower: UPower,
}

impl Backlights {
    fn read(facts: &Facts) -> Result<Option<Self>, FsError> {
        let leds = Led::read_all(&facts.fs)?;
        if leds.is_empty() {
            return Ok(None);
        }
        Ok(Some(Self {
            leds,
            upower: UPower::read(facts)?,
        }))
    }

    fn offered(&self) -> Vec<&Led> {
        if !self.upower.usable() {
            return Vec::new();
        }
        self.leds
            .iter()
            .filter(|led| self.upower.generation.offers(&led.name))
            .collect()
    }

    fn evidence(&self, files: impl IntoIterator<Item = Evidence>, leds: &[&Led]) -> Vec<Evidence> {
        files
            .into_iter()
            .chain(
                self.upower
                    .marker
                    .map(|marker| marker_evidence(UPOWERD, marker, true)),
            )
            .chain(leds.iter().map(|led| led.evidence()))
            .collect()
    }
}

#[allow(clippy::too_many_arguments)]
fn report(
    id: CheckId,
    severity: Severity,
    session: Option<Session>,
    kind: &str,
    message: String,
    evidence: Vec<Evidence>,
    advice: &str,
    repair: Repair,
) -> Proposal {
    let class = if matches!(repair, Repair::None) {
        FixClass::ReportOnly
    } else {
        FixClass::Guided
    };
    let evidence = std::iter::once(Evidence::default())
        .chain(evidence)
        .collect();
    let finding = finding(
        id,
        severity,
        session.unwrap_or(Session::I3),
        kind,
        message,
        evidence,
        class,
        advice,
    );
    let finding = if session.is_none() {
        finding.with_sessions(&[])
    } else {
        finding
    };
    Proposal { finding, repair }
}

fn effective_bindings(config: &Config) -> impl Iterator<Item = &Binding> {
    let superseded: HashSet<_> = config
        .bindings
        .iter()
        .filter_map(|binding| binding.same_as.as_ref())
        .collect();
    config
        .bindings
        .iter()
        .filter(move |binding| match config.session {
            Session::I3 => binding.same_as.is_none(),
            Session::Sway => !superseded.contains(&binding.origin),
            Session::Gnome => false,
        })
}

pub(super) fn pwr023(facts: &Facts) -> Result<Vec<Proposal>, CheckError> {
    let Some(lights) = Backlights::read(facts)? else {
        return Ok(Vec::new());
    };
    let id = KeyboardLightDevices::ID;
    let mut out = Vec::new();
    for led in &lights.leds {
        if keyboard_name(&led.name) && !lights.upower.generation.offers(&led.name) {
            out.push(report(
                id, Severity::Warning, None, "unnamed",
                format!("Neither session's keyboard keys, Settings slider or idle dimming can reach {} through UPower", led.name),
                lights.evidence([], &[led]),
                "Use a driver or UPower build that exposes this light if one is available.",
                Repair::None,
            ));
        }
    }
    let offered = lights.offered();
    if offered.len() >= 2 {
        let (kind, severity, message) = match lights.upower.generation {
            Generation::Composite => {
                let top = offered
                    .iter()
                    .map(|led| led.max)
                    .min()
                    .expect("two offered LEDs");
                (
                    "composite",
                    Severity::Info,
                    format!("UPower drives these keyboard lights together with a ceiling of {top}"),
                )
            }
            Generation::Legacy => {
                let names = offered
                    .iter()
                    .map(|led| led.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ");
                (
                    "one-driven",
                    Severity::Warning,
                    format!(
                        "UPower drives only the first kernel-enumerated light among {names}. Files cannot tell which one it picks"
                    ),
                )
            }
        };
        out.push(report(id, severity, None, kind, message, lights.evidence([], &offered),
            "Check whether the installed UPower generation provides the desired keyboard-light behavior.",
            Repair::None));
    }
    Ok(out)
}
