//! Brightness settings, backlight selection and configured controls.

pub(super) mod commands;
pub(super) mod devices;

use std::collections::BTreeSet;

use doctor_core::fix::Proposal;
use doctor_core::gsettings::Origin;
use doctor_core::gvariant::Value;
use doctor_core::session::join;
use doctor_core::wm::{self, Config};
use doctor_core::{CheckError, CheckId, Evidence, FileKind, FixClass, FsError, Session, Severity};

use crate::bar::brightness_block;
use crate::mon::sensor_available;
use crate::session::{
    input_methods::{marker, markers},
    newest_log,
};
use crate::wm::outputs::{Scheme, screen_tag};

use super::{
    BrightnessBlanking, BrightnessChooser, BrightnessControls, BrightnessSettings, Facts, Judged,
    POWER, finding, gsd_power, setting_evidence,
};
use commands::{Command, Line, Tool};
use devices::{Device, Devices, LEDS, number, writable};

const GSD: &str = "/usr/libexec/gsd-power";
const FLASHBACK: &str = "/usr/bin/gnome-flashback";
const MEDIA: &str = "/usr/libexec/gsd-media-keys";
const KEY_SCHEMA: &str =
    "/usr/share/glib-2.0/schemas/org.gnome.gnome-flashback.keybindings.gschema.xml";
const BAR_SCRIPT: &str = "/usr/share/i3xrocks/scripts/brightness";
const DAEMON: &str = "/usr/bin/regolith-powerd";
const LIGHT: &str = "/usr/bin/light";
const BRIGHTNESSCTL: &str = "/usr/bin/brightnessctl";
const LIGHTCTL: &str = "/usr/bin/lightctl";
const XBACKLIGHT: &str = "/usr/bin/xbacklight";
const SCREEN: &str = "org.gnome.SettingsDaemon.Power.Screen";
const SERVICE: &str = "org.gnome.Shell.Brightness";
const FEDORA_DIM: &str = "brightnessctl -q -c backlight set";
const LIGHT_DIM: &str = "light -S";
const BACKLIGHT_CLASS: &str = "-c backlight";
const LOGIND: &str = "SetBrightness";
const MEDIA_KEY: &str = "screen-brightness";
const FLASHBACK_KEY: &str = "screen-brightness-up";
const KEYS: [&str; 2] = ["XF86MonBrightnessUp", "XF86MonBrightnessDown"];
const IDLE_DIM: &str = "idle-dim";
const AMBIENT: &str = "ambient-enabled";
const DIM_LEVEL: &str = "idle-brightness";
const DESKTOP_SESSION: &str = "org.gnome.desktop.session";
const IDLE_DELAY: &str = "idle-delay";
const IIO: &str = "/sys/bus/iio/devices";
const SETTINGS_NOTE: &str = "Settings hides the Dim Screen and Automatic Brightness switches while no brightness service runs, so the user cannot see why nothing happens.";

fn marked(facts: &Facts, file: &str, needle: &str) -> Result<bool, CheckError> {
    Ok(marker(&facts.fs, file, needle.as_bytes())? == Some(true))
}

pub(super) fn marker_evidence(path: &str, needle: &str, present: bool) -> Evidence {
    let state = if present {
        "contains"
    } else {
        "does not contain"
    };
    Evidence::file(path).with_note(format!("{state} {needle}"))
}

fn installed(facts: &Facts, path: &str) -> Result<bool, FsError> {
    Ok(facts.fs.kind(path)? == FileKind::File)
}

fn x11_ready(facts: &Facts, judged: &Judged) -> Result<bool, FsError> {
    Ok(facts.x11_requires_power
        && gsd_power(facts, &judged.info)?.is_ok()
        && installed(facts, GSD)?
        && installed(facts, FLASHBACK)?)
}

pub(super) fn light_is_setuid_root(facts: &Facts) -> Result<bool, FsError> {
    Ok(facts
        .fs
        .stat_with_owner(LIGHT)?
        .is_some_and(|(stat, uid, _)| stat.kind == FileKind::File && setuid_root(stat.mode, uid)))
}

fn setuid_root(mode: u32, uid: u32) -> bool {
    uid == 0 && mode & 0o4000 != 0
}

#[derive(PartialEq, Eq)]
enum Powerd {
    Service,
    Brightnessctl,
    Light,
    Unknown,
}

impl Powerd {
    fn read(facts: &Facts) -> Result<Self, CheckError> {
        let found = markers(
            &facts.fs,
            DAEMON,
            [
                SERVICE.as_bytes(),
                FEDORA_DIM.as_bytes(),
                LIGHT_DIM.as_bytes(),
            ],
        )?;
        Ok(match found {
            Some([true, _, _]) => Self::Service,
            Some([false, true, _]) => Self::Brightnessctl,
            Some([false, false, true]) => Self::Light,
            _ => Self::Unknown,
        })
    }

    fn evidence(&self) -> Evidence {
        match self {
            Self::Service => marker_evidence(DAEMON, SERVICE, true),
            Self::Brightnessctl => marker_evidence(DAEMON, FEDORA_DIM, true),
            Self::Light => marker_evidence(DAEMON, LIGHT_DIM, true),
            Self::Unknown => marker_evidence(DAEMON, SERVICE, false),
        }
    }
}

fn setting(
    facts: &Facts,
    judged: &Judged,
    schema: &str,
    key: &str,
    default: Value,
) -> (Value, Evidence) {
    if let Some(resolved) = facts.setting(&judged.info, schema, key) {
        let source = setting_evidence(&resolved, schema, key);
        let source = if matches!(resolved.origin, Origin::Default { .. }) {
            source.with_note(format!(
                "{schema} {key} = {} (schema default)",
                resolved.value.print()
            ))
        } else {
            source
        };
        return (resolved.value, source);
    }
    let source = Evidence::default().with_note(format!(
        "{schema} {key} = {} (schema default)",
        default.print()
    ));
    (default, source)
}

fn flag(facts: &Facts, judged: &Judged, key: &str) -> Option<Evidence> {
    let (value, evidence) = setting(facts, judged, POWER, key, Value::Bool(true));
    (value == Value::Bool(true)).then_some(evidence)
}

fn active_dim(facts: &Facts, judged: &Judged) -> Option<[Evidence; 3]> {
    let dim = flag(facts, judged, IDLE_DIM)?;
    let resolved = facts.setting(&judged.info, DESKTOP_SESSION, IDLE_DELAY)?;
    let Value::Uint32(delay) = resolved.value else {
        return None;
    };
    let delay_source = setting_evidence(&resolved, DESKTOP_SESSION, IDLE_DELAY);
    if delay != 0 && delay / 2 < 10 {
        return None;
    }
    let (_, level) = setting(facts, judged, POWER, DIM_LEVEL, Value::Int32(30));
    Some([dim, delay_source, level])
}

fn report(
    id: CheckId,
    session: Session,
    kind: &str,
    severity: Severity,
    message: impl Into<String>,
    evidence: impl IntoIterator<Item = Evidence>,
    advice: &str,
) -> Proposal {
    Proposal::manual(finding(
        id,
        severity,
        session,
        kind,
        message.into(),
        std::iter::once(Evidence::default())
            .chain(evidence)
            .collect(),
        FixClass::ReportOnly,
        advice,
    ))
}

fn no_service(
    facts: &Facts,
    judged: &Judged,
    devices: &Devices,
) -> Result<Option<Proposal>, CheckError> {
    if !x11_ready(facts, judged)?
        || marked(facts, GSD, SCREEN)?
        || marked(facts, FLASHBACK, SERVICE)?
    {
        return Ok(None);
    }
    let mut evidence: Vec<_> = [IDLE_DIM, AMBIENT]
        .into_iter()
        .filter_map(|key| flag(facts, judged, key))
        .collect();
    if evidence.is_empty() {
        return Ok(None);
    }
    evidence.extend([
        marker_evidence(GSD, SCREEN, false),
        marker_evidence(FLASHBACK, SERVICE, false),
    ]);
    evidence.extend(devices.backlights.iter().map(Device::evidence));
    evidence.push(Evidence::default().with_note(SETTINGS_NOTE));
    Ok(Some(report(
        BrightnessSettings::ID,
        Session::I3,
        "no-service",
        Severity::Warning,
        "Dim Screen or Automatic Brightness is enabled, but no X11 component drives the backlight.",
        evidence,
        "Use a gnome-flashback build that provides the brightness service.",
    )))
}

fn ambient_sensor(facts: &Facts) -> Result<Option<Evidence>, FsError> {
    if sensor_available(&facts.inputs)? {
        for name in facts.fs.read_dir(IIO)? {
            let device = join(IIO, &name);
            for name in ["in_illuminance_input", "in_illuminance_raw"] {
                let path = join(&device, name);
                if installed(facts, &path)? {
                    return Ok(Some(Evidence::file(path).with_note("Ambient light sensor")));
                }
            }
        }
    }
    Ok(None)
}

fn sway_settings(
    facts: &Facts,
    judged: &Judged,
    devices: &Devices,
) -> Result<Vec<Proposal>, CheckError> {
    let mut result = Vec::new();
    if facts.powerd_problem()?.is_some() {
        return Ok(result);
    }
    let powerd = Powerd::read(facts)?;
    let dim = if powerd == Powerd::Light {
        active_dim(facts, judged)
    } else {
        None
    };
    if let Some(dim) = dim {
        let candidates = devices.light(None);
        let present = installed(facts, LIGHT)?;
        let blocked = if let Some(account) = &facts.account {
            present
                && !light_is_setuid_root(facts)?
                && !writable(
                    &facts.fs,
                    account,
                    candidates.iter().map(|device| device.path.as_str()),
                )?
        } else {
            false
        };
        if !present || blocked {
            let reason = if present {
                "light is not setuid root and no auto candidate is writable"
            } else {
                "light is missing"
            };
            let evidence = dim
                .into_iter()
                .chain([Evidence::file(LIGHT).with_note(reason), powerd.evidence()])
                .chain(candidates.into_iter().map(Device::evidence));
            result.push(report(
                BrightnessSettings::ID,
                Session::Sway,
                "no-writer",
                Severity::Warning,
                "The active sway dimmer uses light, but it cannot write the backlight.",
                evidence,
                "Provide a writer with access to the backlight brightness file.",
            ));
        }
    }
    let setting = if powerd == Powerd::Service {
        None
    } else {
        flag(facts, judged, AMBIENT)
    };
    let ambient = match setting {
        Some(setting) => ambient_sensor(facts)?.map(|sensor| (setting, sensor)),
        None => None,
    };
    if let Some((setting, sensor)) = ambient {
        let evidence = [setting, sensor, marker_evidence(DAEMON, SERVICE, false)]
            .into_iter()
            .chain(devices.backlights.iter().map(Device::evidence));
        result.push(report(BrightnessSettings::ID, Session::Sway, "ambient-ignored", Severity::Warning,
            "Automatic Brightness is enabled and an ambient sensor is available, but sway's powerd does not follow it.",
            evidence, "Use a powerd build that serves the brightness interface and follows the ambient sensor."));
    }
    Ok(result)
}

pub(super) fn pwr018(facts: &Facts) -> Result<Vec<Proposal>, CheckError> {
    let devices = Devices::read(&facts.fs)?;
    if devices.backlights.is_empty() {
        return Ok(Vec::new());
    }
    let mut result = Vec::new();
    if let Some(judged) = facts.session(Session::I3) {
        result.extend(no_service(facts, judged, &devices)?);
    }
    if let Some(judged) = facts.session(Session::Sway) {
        result.extend(sway_settings(facts, judged, &devices)?);
    }
    Ok(result)
}

pub(super) fn pwr019(facts: &Facts) -> Result<Vec<Proposal>, CheckError> {
    let (Some(i3), Some(sway)) = (facts.session(Session::I3), facts.session(Session::Sway)) else {
        return Ok(Vec::new());
    };
    let devices = Devices::read(&facts.fs)?;
    if devices.backlights.len() < 2 || !x11_ready(facts, i3)? || facts.powerd_problem()?.is_some() {
        return Ok(Vec::new());
    }
    let (x11, marker, rule) = if marked(facts, GSD, SCREEN)? {
        (
            devices.gsd(),
            marker_evidence(GSD, SCREEN, true),
            "i3 gsd: firmware, then platform, then enabled raw, then raw, in devpath order",
        )
    } else if marked(facts, FLASHBACK, SERVICE)? {
        (
            devices.flashback(&facts.fs)?,
            marker_evidence(FLASHBACK, SERVICE, true),
            "i3 gnome-flashback: firmware, then platform, then raw on the enabled built-in DRM connector, then raw, in devpath order",
        )
    } else {
        return Ok(Vec::new());
    };
    let powerd = Powerd::read(facts)?;
    let mut settings = Vec::new();
    let (wayland, sway_rule) = match powerd {
        Powerd::Service => (
            devices.powerd(),
            "sway powerd: positive maximum, then firmware, platform, raw or other, then smallest name",
        ),
        Powerd::Light => {
            let Some(dim) = active_dim(facts, sway) else {
                return Ok(Vec::new());
            };
            settings.extend(dim);
            let candidates = devices.light(None);
            let pick = match candidates.as_slice() {
                [device] => Some(*device),
                _ => None,
            };
            (
                pick,
                "sway powerd via light: highest max_brightness, with no tie",
            )
        }
        Powerd::Brightnessctl | Powerd::Unknown => return Ok(Vec::new()),
    };
    let (Some(x11), Some(wayland)) = (x11, wayland) else {
        return Ok(Vec::new());
    };
    if x11.name == wayland.name {
        return Ok(Vec::new());
    }
    let severity = if x11.disabled_raw() || wayland.disabled_raw() {
        Severity::Warning
    } else {
        Severity::Info
    };
    let evidence = settings.into_iter().chain([
        marker,
        powerd.evidence(),
        x11.evidence(),
        wayland.evidence(),
        Evidence::default().with_note(rule),
        Evidence::default().with_note(sway_rule),
    ]);
    Ok(vec![report(
        BrightnessChooser::ID,
        Session::Sway,
        "mismatch",
        severity,
        format!(
            "The i3 writer selects {}, while the sway dimmer would select {}.",
            x11.name, wayland.name
        ),
        evidence,
        "Check which device drives the intended panel. Order-dependent brightnessctl picks and light ties are outside this comparison.",
    )])
}

fn x11_controls(
    facts: &Facts,
    config: &Config,
    devices: &Devices,
) -> Result<Vec<Proposal>, CheckError> {
    let mut result = Vec::new();
    if devices.backlights.is_empty() {
        return Ok(result);
    }
    let unbound: Vec<_> = KEYS
        .into_iter()
        .filter(|key| {
            !config
                .bindings
                .iter()
                .any(|binding| binding.key.eq_ignore_ascii_case(key))
        })
        .collect();
    if !unbound.is_empty()
        && !marked(facts, MEDIA, MEDIA_KEY)?
        && !marked(facts, KEY_SCHEMA, FLASHBACK_KEY)?
    {
        let missing = unbound.join(" or ");
        let evidence = [
            Evidence::default().with_note(format!("Unbound: {missing}")),
            marker_evidence(MEDIA, MEDIA_KEY, false),
            marker_evidence(KEY_SCHEMA, FLASHBACK_KEY, false),
        ]
        .into_iter()
        .chain(devices.backlights.iter().map(Device::evidence));
        result.push(report(
            BrightnessControls::ID,
            Session::I3,
            "unhandled",
            Severity::Warning,
            format!("No X11 component or i3 binding handles {missing}."),
            evidence,
            "Add an i3 brightness binding or install a component that handles the brightness keys.",
        ));
    }
    let block = if !marked(facts, GSD, SCREEN)? && marked(facts, BAR_SCRIPT, SCREEN)? {
        brightness_block(&facts.context)?
    } else {
        None
    };
    if let Some(block) = block {
        let evidence = [
            Evidence::file(block),
            marker_evidence(BAR_SCRIPT, SCREEN, true),
            marker_evidence(GSD, SCREEN, false),
        ]
        .into_iter()
        .chain(devices.backlights.iter().map(Device::evidence));
        result.push(report(BrightnessControls::ID, Session::I3, "no-interface", Severity::Warning,
            "The i3xrocks brightness block hides itself because the gsd screen interface it asks for is absent.",
            evidence, "Use a brightness block that reads the available backlight interface."));
    }
    Ok(result)
}

fn randr_evidence(facts: &Facts, session: Session) -> Result<Option<Vec<Evidence>>, CheckError> {
    if !installed(facts, XBACKLIGHT)?
        || facts.inputs.owner(XBACKLIGHT)?.as_deref() != Some("xbacklight")
    {
        return Ok(None);
    }
    let mut evidence =
        vec![Evidence::file(XBACKLIGHT).with_note("Owned by the RandR xbacklight package")];
    if session == Session::I3 {
        let Some(path) = newest_log(&facts.fs, facts.home.as_deref()) else {
            return Ok(None);
        };
        let text = facts.fs.read_to_string(&path)?.unwrap_or_default();
        let Some(index) = text
            .lines()
            .position(|line| screen_tag(line) == Some(Scheme::Modesetting))
        else {
            return Ok(None);
        };
        evidence.push(
            Evidence::file(path)
                .at_line(index as u32 + 1)
                .with_note("Xorg modeset driver tag"),
        );
    }
    Ok(Some(evidence))
}

struct Tools {
    light: bool,
    setuid: bool,
    brightnessctl: bool,
    logind: bool,
    backlight_only: bool,
    wrapper_minimum: bool,
}

impl Tools {
    fn read(facts: &Facts) -> Result<Self, CheckError> {
        Ok(Self {
            light: installed(facts, LIGHT)?,
            setuid: light_is_setuid_root(facts)?,
            brightnessctl: installed(facts, BRIGHTNESSCTL)?,
            logind: marked(facts, BRIGHTNESSCTL, LOGIND)?,
            backlight_only: marked(facts, LIGHTCTL, BACKLIGHT_CLASS)?,
            wrapper_minimum: commands::wrapper_minimum(&facts.fs, LIGHTCTL)?,
        })
    }

    fn resolve<'a>(&self, command: Command<'a>) -> Option<(&'static str, Tool<'a>)> {
        let tool = match command {
            Command::Direct(tool @ Tool::Light { .. }) if self.light => {
                return Some((tool.name(), tool));
            }
            Command::Direct(tool @ Tool::Brightnessctl { .. }) if self.brightnessctl => {
                return Some((tool.name(), tool));
            }
            Command::Lightctl { down } if self.brightnessctl => Tool::Brightnessctl {
                backlight_only: self.backlight_only,
                lowers_to_zero: down && !self.wrapper_minimum,
            },
            Command::Lightctl { down } if self.light => Tool::Light {
                target: None,
                lowers_to_zero: down,
            },
            _ => return None,
        };
        Some(("lightctl", tool))
    }

    fn access_marker(&self, tool: Tool<'_>) -> Evidence {
        match tool {
            Tool::Light { .. } => {
                Evidence::file(LIGHT).with_note("light does not have the setuid bit with owner 0")
            }
            Tool::Brightnessctl { .. } => marker_evidence(BRIGHTNESSCTL, LOGIND, false),
        }
    }

    fn direct_write(&self, tool: Tool<'_>) -> bool {
        match tool {
            Tool::Light { .. } => self.setuid,
            Tool::Brightnessctl { .. } => self.logind,
        }
    }
}

fn candidates<'a>(tool: Tool<'_>, devices: &'a Devices) -> Vec<&'a Device> {
    match tool {
        Tool::Light { target, .. } => devices.light(target),
        Tool::Brightnessctl { .. } => devices.backlights.iter().collect(),
    }
}

fn no_access(
    facts: &Facts,
    tools: &Tools,
    tool: Tool<'_>,
    devices: &Devices,
) -> Result<Option<Vec<Evidence>>, FsError> {
    if devices.backlights.is_empty() || tools.direct_write(tool) {
        return Ok(None);
    }
    let Some(account) = &facts.account else {
        return Ok(None);
    };
    let candidates = candidates(tool, devices);
    let leds: Vec<_> = if matches!(
        tool,
        Tool::Brightnessctl {
            backlight_only: false,
            ..
        }
    ) {
        devices.leds.iter().map(|name| join(LEDS, name)).collect()
    } else {
        Vec::new()
    };
    let paths = candidates
        .iter()
        .map(|device| device.path.as_str())
        .chain(leds.iter().map(String::as_str));
    if writable(&facts.fs, account, paths)? {
        return Ok(None);
    }
    let evidence = std::iter::once(tools.access_marker(tool))
        .chain(candidates.into_iter().map(Device::evidence))
        .chain(
            leds.into_iter()
                .map(|path| Evidence::file(path).with_note("LED candidate")),
        )
        .collect();
    Ok(Some(evidence))
}

fn control_report(
    session: Session,
    kind: &str,
    line: &Line,
    evidence: Vec<Evidence>,
    message: &str,
    advice: &str,
) -> Proposal {
    report(
        BrightnessControls::ID,
        session,
        kind,
        Severity::Warning,
        message,
        std::iter::once(line.evidence()).chain(evidence),
        advice,
    )
}

fn line_controls(
    facts: &Facts,
    session: Session,
    config: &Config,
    devices: &Devices,
    result: &mut Vec<Proposal>,
) -> Result<(), CheckError> {
    let lines = commands::lines(config);
    if !lines.iter().any(|line| line.commands().next().is_some()) {
        return Ok(());
    }
    let tools = Tools::read(facts)?;
    let randr = if lines
        .iter()
        .any(|line| line.commands().any(|cmd| matches!(cmd, Command::Randr)))
    {
        randr_evidence(facts, session)?
    } else {
        None
    };
    for line in lines {
        let mut seen = BTreeSet::new();
        for command in line.commands() {
            let finding = match command {
                Command::Gamma => Some(("gamma-only", Vec::new(),
                    "xrandr --brightness changes the gamma ramp, not the backlight.",
                    "Use a backlight control to change the panel's light output.")),
                Command::Randr => randr.clone().map(|evidence| ("no-randr-backlight", evidence,
                    "The installed xbacklight uses RandR and this session exposes no RandR Backlight property.",
                    "Use a sysfs or logind backlight control. Unowned xbacklight files are not judged.")),
                Command::Lightctl { .. } if session == Session::Sway && !tools.brightnessctl && !tools.light =>
                    Some(("no-tool", vec![Evidence::file(BRIGHTNESSCTL).with_note("Missing"), Evidence::file(LIGHT).with_note("Missing")],
                        "lightctl has neither helper installed and does not change the brightness.",
                        "Install a backlight helper.")),
                Command::Lightctl { .. } if session == Session::Sway && tools.brightnessctl
                    && !tools.backlight_only && devices.backlights.is_empty() && !devices.leds.is_empty() =>
                    Some(("led", std::iter::once(marker_evidence(LIGHTCTL, BACKLIGHT_CLASS, false))
                        .chain(devices.leds.iter().map(|name| Evidence::file(join(LEDS, name)).with_note("LED candidate"))).collect(),
                        "lightctl uses brightnessctl without the backlight class. With no backlight, the step targets an LED.",
                        "Limit the helper to the backlight class for screen brightness keys.")),
                _ => match tools.resolve(command) {
                    Some((_, tool)) => no_access(facts, &tools, tool, devices)?.map(|evidence|
                        ("no-access", evidence, "This brightness command has no writable brightness candidate for the session account.",
                         "Give the session account access to a candidate brightness file or use a privileged backlight interface.")),
                    None => None,
                },
            };
            if let Some((kind, evidence, message, advice)) = finding {
                if seen.insert(kind) {
                    result.push(control_report(
                        session, kind, &line, evidence, message, advice,
                    ));
                }
            }
        }
    }
    Ok(())
}

pub(super) fn pwr020(facts: &Facts) -> Result<Vec<Proposal>, CheckError> {
    let devices = Devices::read(&facts.fs)?;
    let world = wm::World::read(&facts.fs, facts.home.as_deref());
    let mut result = Vec::new();
    for judged in &facts.judged {
        let session = judged.info.session;
        if session == Session::I3 && !x11_ready(facts, judged)? {
            continue;
        }
        let config = world.config(&facts.fs, session);
        if session == Session::I3 {
            result.extend(x11_controls(facts, &config, &devices)?);
        }
        line_controls(facts, session, &config, &devices, &mut result)?;
    }
    Ok(result)
}

fn light_minimum(
    facts: &Facts,
    session: &Judged,
    setuid: bool,
    target: Option<&str>,
) -> Result<Option<(String, u64)>, FsError> {
    let config = if setuid {
        Some("/etc/light".to_owned())
    } else {
        session
            .model
            .config_home(&facts.inputs)
            .map(|home| join(&home, "light"))
    };
    let Some(config) = config else {
        return Ok(None);
    };
    let target = target.unwrap_or("auto");
    let path = join(
        &config,
        &format!("targets/sysfs/backlight/{target}/minimum"),
    );
    let minimum = facts
        .fs
        .read_configured(&path)?
        .and_then(|bytes| number(std::str::from_utf8(&bytes).ok()?))
        .unwrap_or_default();
    Ok(Some((path, minimum)))
}

pub(super) fn pwr021(facts: &Facts) -> Result<Vec<Proposal>, CheckError> {
    let devices = Devices::read(&facts.fs)?;
    if !devices
        .backlights
        .iter()
        .any(|device| device.raw() && device.max >= 100)
    {
        return Ok(Vec::new());
    }
    let tools = Tools::read(facts)?;
    let world = wm::World::read(&facts.fs, facts.home.as_deref());
    let mut result = Vec::new();
    for judged in &facts.judged {
        let session = judged.info.session;
        if session == Session::I3 && !x11_ready(facts, judged)? {
            continue;
        }
        let config = world.config(&facts.fs, session);
        for line in commands::lines(&config) {
            let mut seen = BTreeSet::new();
            for (kind, tool) in line.commands().filter_map(|command| tools.resolve(command)) {
                if !tool.lowers_to_zero() || seen.contains(kind) {
                    continue;
                }
                let affected: Vec<_> = candidates(tool, &devices)
                    .into_iter()
                    .filter(|device| device.raw() && device.max >= 100)
                    .collect();
                if affected.is_empty() {
                    continue;
                }
                let mut evidence = vec![line.evidence()];
                if let Tool::Light { target, .. } = tool {
                    if let Some((path, value)) = light_minimum(facts, judged, tools.setuid, target)?
                    {
                        if value >= 1 {
                            continue;
                        }
                        evidence.push(Evidence::file(path).with_note("No positive raw minimum"));
                    }
                }
                let (path, note) = match tool {
                    Tool::Light { .. } => (
                        LIGHT,
                        "light can step to zero without a positive raw minimum",
                    ),
                    Tool::Brightnessctl { .. } => {
                        (BRIGHTNESSCTL, "brightnessctl keeps zero unless -n is given")
                    }
                };
                if kind == "lightctl" {
                    evidence.push(
                        Evidence::file(LIGHTCTL)
                            .with_note(format!("lightctl uses {}", tool.name())),
                    );
                }
                evidence.push(Evidence::file(path).with_note(note));
                evidence.extend(affected.into_iter().map(Device::evidence));
                evidence.push(Evidence::default().with_note("Legacy gsd and the Flashback service keep MAX(1, max_brightness / 100), or 0 on raw hardware below 99. Powerd's brightness service keeps at least 1 above 0%. brightnessctl -n keeps 1, or -nN keeps N raw."));
                result.push(report(BrightnessBlanking::ID, session, kind, Severity::Warning,
                    format!("{kind} can step a raw panel to zero brightness."), evidence,
                    "Configure a positive minimum for the helper or use the session brightness service."));
                seen.insert(kind);
            }
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use doctor_core::{Context, RootFs};

    use super::{Facts, Session, Tool, Tools, light_minimum, pwr021, setuid_root};
    use crate::session::fixture::{context, regolith};

    #[test]
    fn only_root_owned_setuid_light_is_privileged() {
        assert!(setuid_root(0o4755, 0));
        assert!(!setuid_root(0o4755, 1000));
        assert!(!setuid_root(0o755, 0));
    }

    #[test]
    fn privileged_light_writes_directly_and_reads_the_system_minimum() {
        let tree = regolith("");
        let path = "/etc/light/targets/sysfs/backlight/panel/minimum";
        tree.file(path, "5\n");
        let facts = Facts::gather(&context(&tree)).unwrap().unwrap();
        let session = facts.session(Session::Sway).unwrap();
        let tool = Tool::Light {
            target: Some("panel"),
            lowers_to_zero: true,
        };
        let mut tools = Tools::read(&facts).unwrap();
        assert!(!tools.direct_write(tool));
        tools.setuid = setuid_root(0o4755, 0);
        assert!(tools.direct_write(tool));
        assert_eq!(
            light_minimum(&facts, session, tools.setuid, Some("panel")).unwrap(),
            Some((path.to_owned(), 5))
        );
    }

    #[test]
    fn a_zero_step_is_reported_when_no_light_config_home_is_known() {
        let tree = regolith("");
        tree.file("/etc/regolith/sway/config", "exec light -S 0\n")
            .file("/usr/bin/light", "#!/bin/sh\n")
            .file("/sys/class/backlight/panel/type", "raw\n")
            .file("/sys/class/backlight/panel/max_brightness", "200\n");
        let cx = Context::new(RootFs::new(tree.root()).unwrap());
        let facts = Facts::gather(&cx).unwrap().unwrap();
        let session = facts.session(Session::Sway).unwrap();
        assert_eq!(light_minimum(&facts, session, false, None).unwrap(), None);
        let proposals = pwr021(&facts).unwrap();
        assert_eq!(proposals.len(), 1);
        assert_eq!(
            proposals[0].finding.message,
            "light can step a raw panel to zero brightness."
        );
    }
}
