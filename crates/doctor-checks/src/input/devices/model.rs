use doctor_core::gsettings::{Profile, Resolved, Schema, SessionInfo, Settings};
use doctor_core::gvariant::Value;
use doctor_core::installed::PackageSystem;
use doctor_core::{CheckError, Evidence, Session, rpmdb};

use crate::desktop::Desktop;
use crate::session::input_methods::markers;
use crate::settings::{note, origin_evidence, schema_arg};
use crate::wm_view::{InputMapping, InputSetting};

use super::super::parse::{Invocation, user_device_commands};
use super::super::{builtin_sway, flashback_runs, gate, installed_session, judged_sway};

const TABLETS: &str = "/org/gnome/desktop/peripherals/tablets/";
const STYLI: &str = "/org/gnome/desktop/peripherals/stylus/";
const TOUCHSCREENS: &str = "/org/gnome/desktop/peripherals/touchscreens/";
const TABLET_SCHEMA: &str = "org.gnome.desktop.peripherals.tablet";
const STYLUS_SCHEMA: &str = "org.gnome.desktop.peripherals.tablet.stylus";
const PAD_SCHEMA: &str = "org.gnome.desktop.peripherals.tablet.pad-button";
const TOUCH_SCHEMA: &str = "org.gnome.desktop.peripherals.touchscreen";
const TRACKBALL_SCHEMA: &str = "org.gnome.desktop.peripherals.trackball";
const MOUSE_SCHEMA: &str = "org.gnome.desktop.peripherals.mouse";
const FLASHBACK: &str = "/usr/bin/gnome-flashback";
const INPUTD: &str = "/usr/bin/regolith-inputd";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum DeviceKind {
    Tablet,
    Stylus,
    Pad,
    Touchscreen,
    Trackball,
}

impl DeviceKind {
    pub(super) fn schema(self) -> &'static str {
        match self {
            Self::Tablet => TABLET_SCHEMA,
            Self::Stylus => STYLUS_SCHEMA,
            Self::Pad => PAD_SCHEMA,
            Self::Touchscreen => TOUCH_SCHEMA,
            Self::Trackball => TRACKBALL_SCHEMA,
        }
    }

    fn keys(self) -> &'static [&'static str] {
        match self {
            Self::Tablet => &["output", "mapping", "area", "keep-aspect", "left-handed"],
            Self::Stylus => &[
                "pressure-curve",
                "pressure-range",
                "eraser-pressure-curve",
                "eraser-pressure-range",
                "button-action",
                "secondary-button-action",
                "tertiary-button-action",
                "button-keybinding",
                "secondary-button-keybinding",
                "tertiary-button-keybinding",
                "eraser-button-mode",
                "eraser-button-action",
                "eraser-button-keybinding",
            ],
            Self::Pad => &["action", "keybinding"],
            Self::Touchscreen => &["output"],
            Self::Trackball => &[
                "scroll-wheel-emulation-button",
                "scroll-wheel-emulation-button-lock",
                "accel-profile",
                "middle-click-emulation",
            ],
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum Build {
    Flashback {
        fork: bool,
    },
    Inputd {
        tablet: bool,
        touch: bool,
        trackball: bool,
    },
}

impl Build {
    fn flashback(desktop: &Desktop<'_>) -> Result<Self, CheckError> {
        let [fork] =
            markers(&desktop.cx.fs, FLASHBACK, [STYLUS_SCHEMA.as_bytes()])?.unwrap_or_default();
        Ok(Self::Flashback { fork })
    }

    fn inputd(desktop: &Desktop<'_>) -> Result<Self, CheckError> {
        let [tablet, touch, trackball] = markers(
            &desktop.cx.fs,
            INPUTD,
            [
                TABLETS.as_bytes(),
                TOUCH_SCHEMA.as_bytes(),
                TRACKBALL_SCHEMA.as_bytes(),
            ],
        )?
        .unwrap_or_default();
        Ok(Self::Inputd {
            tablet,
            touch,
            trackball,
        })
    }

    pub(super) fn marker(self, device: DeviceKind) -> Evidence {
        let (binary, marker, present) = match self {
            Self::Flashback { fork } => (FLASHBACK, STYLUS_SCHEMA, fork),
            Self::Inputd {
                tablet,
                touch,
                trackball,
            } => match device {
                DeviceKind::Touchscreen => (INPUTD, TOUCH_SCHEMA, touch),
                DeviceKind::Trackball => (INPUTD, TRACKBALL_SCHEMA, trackball),
                _ => (INPUTD, TABLETS, tablet),
            },
        };
        let status = if present { "present" } else { "absent" };
        Evidence::file(binary).with_note(format!("Marker {marker} is {status}"))
    }

    pub(super) fn sync_stop(self) -> Option<Evidence> {
        matches!(self, Self::Inputd { touch: false, .. }).then(|| {
            Evidence::file(INPUTD).with_note(format!(
                concat!(
                    "With the {} marker absent, the first sway input event from a tablet tool, ",
                    "tablet pad, touchscreen or switch stops inputd's event thread. ",
                    "Changes from sway stop reaching GNOME until inputd restarts. ",
                    "GNOME-to-sway updates continue."
                ),
                TOUCH_SCHEMA
            ))
        })
    }

    pub(super) fn ignores_tablet_key(
        self,
        kind: DeviceKind,
        setting: &Setting,
        driver: bool,
    ) -> bool {
        if !setting.set {
            return false;
        }
        match self {
            Self::Flashback { fork: false } => true,
            Self::Flashback { fork: true } => match kind {
                DeviceKind::Tablet => false,
                DeviceKind::Stylus => setting.name.starts_with("eraser-button-"),
                DeviceKind::Pad => {
                    !driver
                        || (setting.name == "action"
                            && !matches!(&setting.resolved.value, Value::String(action) if action == "keybinding"))
                }
                _ => false,
            },
            Self::Inputd { tablet, .. } => kind != DeviceKind::Tablet || !tablet,
        }
    }
}

pub(super) struct Wacom {
    pub(super) installed: bool,
    path: &'static str,
    package: &'static str,
}

impl Wacom {
    fn read(desktop: &Desktop<'_>) -> Result<Self, CheckError> {
        let fs = &desktop.cx.fs;
        let (path, package) = match PackageSystem::of(fs)? {
            PackageSystem::Dpkg => ("/var/lib/dpkg/status", "xserver-xorg-input-wacom"),
            PackageSystem::Rpm => (
                rpmdb::locate(fs)?.unwrap_or(rpmdb::PATHS[0]),
                "xorg-x11-drv-wacom",
            ),
        };
        Ok(Self {
            installed: desktop.has_package(package)?,
            path,
            package,
        })
    }

    pub(super) fn evidence(&self) -> Evidence {
        let status = if self.installed {
            "installed"
        } else {
            "not installed"
        };
        Evidence::file(self.path).with_note(format!("{} is {status}", self.package))
    }
}

pub(super) struct Setting {
    pub(super) name: &'static str,
    pub(super) resolved: Resolved,
    pub(super) set: bool,
}

impl Setting {
    pub(super) fn evidence(&self, schema: &str) -> Evidence {
        origin_evidence(
            &self.resolved.origin,
            note(schema, self.name, &self.resolved.value),
        )
    }
}

pub(super) struct Device {
    pub(super) kind: DeviceKind,
    pub(super) path: String,
    pub(super) schema: String,
    pub(super) keys: Vec<Setting>,
}

impl Device {
    fn resolve(
        settings: &Settings,
        session: &SessionInfo,
        kind: DeviceKind,
        schema: &Schema,
        path: &str,
    ) -> Self {
        let keys = kind
            .keys()
            .iter()
            .filter_map(|&name| {
                let (_, key) = settings.key(&schema.id, name)?;
                let resolved = settings.resolve(schema, path, key, &session.desktops);
                let set = resolved.value != key.default;
                Some(Setting {
                    name,
                    resolved,
                    set,
                })
            })
            .collect();
        Self {
            kind,
            path: path.to_owned(),
            schema: schema_arg(schema, path),
            keys,
        }
    }

    pub(super) fn key(&self, name: &str) -> Option<&Setting> {
        self.keys.iter().find(|key| key.name == name)
    }

    pub(super) fn mapping(&self) -> Option<(&Setting, usize)> {
        let key = self.key("output")?;
        let length = mapped_output_length(&key.resolved.value)?;
        Some((key, length))
    }

    pub(super) fn touch_id(&self) -> &str {
        self.path
            .trim_end_matches('/')
            .rsplit('/')
            .next()
            .unwrap_or_default()
    }
}

fn mapped_output_length(value: &Value) -> Option<usize> {
    let Value::Array(_, values) = value else {
        return None;
    };
    let first = values.get(..3)?;
    first
        .iter()
        .any(|part| matches!(part, Value::String(text) if !text.is_empty()))
        .then_some(values.len())
}

fn lower_hex(text: &str) -> bool {
    !text.is_empty()
        && text
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

fn device_id(text: &str) -> bool {
    text.split_once(':').is_some_and(|(vendor, product)| {
        vendor.len() == 4 && product.len() == 4 && lower_hex(vendor) && lower_hex(product)
    })
}

fn directories(profile: &Profile, parent: &str) -> impl Iterator<Item = String> {
    profile
        .children(parent)
        .into_iter()
        .filter_map(|name| name.strip_suffix('/').map(str::to_owned))
}

fn paths(profile: &Profile) -> Vec<(DeviceKind, String)> {
    let mut paths = Vec::new();
    for name in directories(profile, TABLETS).filter(|name| device_id(name)) {
        let path = format!("{TABLETS}{name}/");
        for button in directories(profile, &path) {
            if matches!(
                button.as_bytes(),
                [b'b', b'u', b't', b't', b'o', b'n', b'A'..=b'Z']
            ) {
                paths.push((DeviceKind::Pad, format!("{path}{button}/")));
            }
        }
        paths.push((DeviceKind::Tablet, path));
    }
    for name in directories(profile, STYLI) {
        if lower_hex(&name) || name.strip_prefix("default-").is_some_and(device_id) {
            paths.push((DeviceKind::Stylus, format!("{STYLI}{name}/")));
        }
    }
    for name in directories(profile, TOUCHSCREENS).filter(|name| device_id(name)) {
        paths.push((DeviceKind::Touchscreen, format!("{TOUCHSCREENS}{name}/")));
    }
    paths
}

fn active_profile(value: &Value) -> bool {
    matches!(value, Value::String(text) if matches!(text.as_str(), "flat" | "adaptive"))
}

fn sends_profile(trackball: Option<&Value>, mouse: Option<&Value>) -> bool {
    trackball.is_some_and(|value| {
        active_profile(value)
            || (matches!(value, Value::String(text) if text == "default")
                && mouse.is_some_and(active_profile))
    })
}

pub(super) struct DeviceSession {
    pub(super) session: Session,
    pub(super) build: Build,
    pub(super) devices: Vec<Device>,
    pub(super) window_commands: Vec<Invocation>,
    mouse_profile: Option<Resolved>,
}

impl DeviceSession {
    pub(super) fn read(
        settings: &Settings,
        session: &SessionInfo,
        build: Build,
        paths: &[(DeviceKind, String)],
        window_commands: Vec<Invocation>,
    ) -> Self {
        let mut devices: Vec<_> = paths
            .iter()
            .filter_map(|(kind, path)| {
                let schema = settings.schema(kind.schema())?;
                Some(Device::resolve(settings, session, *kind, schema, path))
            })
            .collect();
        if let Some(schema) = settings.schema(TRACKBALL_SCHEMA) {
            if let Some(path) = schema.path.as_deref() {
                devices.push(Device::resolve(
                    settings,
                    session,
                    DeviceKind::Trackball,
                    schema,
                    path,
                ));
            }
        }
        let mouse_profile =
            settings
                .key(MOUSE_SCHEMA, "accel-profile")
                .and_then(|(schema, key)| {
                    Some(settings.resolve(schema, schema.path.as_deref()?, key, &session.desktops))
                });
        Self {
            session: session.session,
            build,
            devices,
            window_commands,
            mouse_profile,
        }
    }

    pub(super) fn trackball(&self) -> Option<&Device> {
        self.devices
            .iter()
            .find(|device| device.kind == DeviceKind::Trackball)
    }

    pub(super) fn sends_profile(&self) -> bool {
        sends_profile(
            self.trackball()
                .and_then(|device| device.key("accel-profile"))
                .map(|key| &key.resolved.value),
            self.mouse_profile.as_ref().map(|key| &key.value),
        )
    }

    pub(super) fn mouse_profile_evidence(&self) -> Option<Evidence> {
        let profile = self.mouse_profile.as_ref()?;
        Some(origin_evidence(
            &profile.origin,
            note(MOUSE_SCHEMA, "accel-profile", &profile.value),
        ))
    }
}

pub(super) struct Model {
    pub(super) sessions: Vec<DeviceSession>,
    pub(super) wacom: Option<Wacom>,
    pub(super) sway_inputs: Vec<InputSetting>,
    pub(super) sway_mappings: Vec<InputMapping>,
    pub(super) unjudged: Vec<(Session, &'static str)>,
    pub(super) settings: Option<Settings>,
    pub(super) home: Option<String>,
}

impl Model {
    pub(super) fn read(desktop: &mut Desktop<'_>) -> Result<Self, CheckError> {
        let unjudged = builtin_sway(desktop);
        let mut active = Vec::new();
        if let Some(session) = installed_session(desktop, Session::I3).cloned() {
            if flashback_runs(desktop, &session)? {
                active.push((session, Build::flashback(desktop)?));
            }
        }
        if let Some(session) = judged_sway(desktop).cloned() {
            if matches!(gate::sway(desktop)?, gate::SwayMirror::Active) {
                active.push((session, Build::inputd(desktop)?));
            }
        }
        let wacom = if active
            .iter()
            .any(|(session, _)| session.session == Session::I3)
        {
            Some(Wacom::read(desktop)?)
        } else {
            None
        };
        let sway_inputs = if active.iter().any(|(_, build)| {
            matches!(
                build,
                Build::Inputd { touch: true, .. }
                    | Build::Inputd {
                        trackball: true,
                        ..
                    }
            )
        }) {
            desktop
                .wm(Session::Sway)?
                .pointer_inputs
                .iter()
                .filter(|input| input.place.user)
                .cloned()
                .collect()
        } else {
            Vec::new()
        };
        let settings = if active.is_empty() {
            None
        } else {
            Some(desktop.take_settings()?)
        };
        let mut sessions = Vec::new();
        let mut sway_mappings = Vec::new();
        if let Some(settings) = &settings {
            let paths = paths(&settings.profile);
            for (session, build) in active {
                let config = desktop.wm(session.session)?;
                let window_commands = user_device_commands(config);
                if matches!(build, Build::Inputd { touch: true, .. }) {
                    sway_mappings.clone_from(&config.input_mappings);
                }
                sessions.push(DeviceSession::read(
                    settings,
                    &session,
                    build,
                    &paths,
                    window_commands,
                ));
            }
        }
        Ok(Self {
            sessions,
            wacom,
            sway_inputs,
            sway_mappings,
            unjudged,
            settings,
            home: desktop.home.clone(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use doctor_core::gsettings::Origin;
    use doctor_core::gvariant::Type;
    use doctor_core::testutil::TempTree;
    use doctor_core::{Context, RootFs};

    fn string(text: &str) -> Value {
        Value::String(text.to_owned())
    }

    #[test]
    fn detects_independent_markers_and_ignores_the_bare_tablet_schema() {
        let tree = TempTree::new();
        let cx = Context::new(RootFs::new(tree.root()).unwrap());
        let desktop = Desktop::load(&cx).unwrap();
        assert!(matches!(
            Build::flashback(&desktop).unwrap(),
            Build::Flashback { fork: false }
        ));
        assert!(matches!(
            Build::inputd(&desktop).unwrap(),
            Build::Inputd {
                tablet: false,
                touch: false,
                trackball: false
            }
        ));
        tree.file(FLASHBACK, TABLET_SCHEMA);
        tree.file(INPUTD, format!("{STYLUS_SCHEMA} {TOUCH_SCHEMA}"));
        assert!(matches!(
            Build::flashback(&desktop).unwrap(),
            Build::Flashback { fork: false }
        ));
        assert!(matches!(
            Build::inputd(&desktop).unwrap(),
            Build::Inputd {
                tablet: false,
                touch: true,
                trackball: false
            }
        ));
        tree.file(FLASHBACK, STYLUS_SCHEMA);
        tree.file(INPUTD, format!("{TABLETS} {TRACKBALL_SCHEMA}"));
        assert!(matches!(
            Build::flashback(&desktop).unwrap(),
            Build::Flashback { fork: true }
        ));
        assert!(matches!(
            Build::inputd(&desktop).unwrap(),
            Build::Inputd {
                tablet: true,
                touch: false,
                trackball: true
            }
        ));
    }

    #[test]
    fn output_requires_three_values_and_a_nonempty_identity() {
        let output = |parts: &[&str]| {
            Value::Array(
                Type::parse("as").unwrap(),
                parts.iter().map(|part| string(part)).collect(),
            )
        };
        for parts in [
            &[][..],
            &["Dell", "123"][..],
            &["", "", ""][..],
            &["", "", "", "DP-1"][..],
        ] {
            assert_eq!(mapped_output_length(&output(parts)), None);
        }
        assert_eq!(mapped_output_length(&output(&["", "123", ""])), Some(3));
        assert_eq!(
            mapped_output_length(&output(&["Dell", "", "", "DP-1", "extra"])),
            Some(5)
        );
        assert_eq!(mapped_output_length(&Value::Bool(true)), None);
    }

    #[test]
    fn trackball_profile_takes_priority_and_falls_back_to_mouse() {
        let default = string("default");
        for profile in [string("flat"), string("adaptive")] {
            assert!(sends_profile(Some(&profile), Some(&default)));
            assert!(sends_profile(Some(&default), Some(&profile)));
        }
        assert!(!sends_profile(Some(&default), Some(&default)));
        assert!(!sends_profile(Some(&default), None));
        assert!(!sends_profile(None, None));
    }

    #[test]
    fn fork_only_applies_active_pad_keybindings_and_needs_the_driver() {
        let build = Build::Flashback { fork: true };
        let setting = |name, value, set| Setting {
            name,
            set,
            resolved: Resolved {
                value: string(value),
                locked: false,
                origin: Origin::User {
                    path: "/db/user".to_owned(),
                },
                ignored: Vec::new(),
            },
        };
        let action = setting("action", "keybinding", true);
        let help = setting("action", "help", true);
        let binding = setting("keybinding", "<Super>a", true);
        let default = setting("action", "none", false);
        assert!(!build.ignores_tablet_key(DeviceKind::Pad, &action, true));
        assert!(!build.ignores_tablet_key(DeviceKind::Pad, &binding, true));
        assert!(build.ignores_tablet_key(DeviceKind::Pad, &help, true));
        assert!(!build.ignores_tablet_key(DeviceKind::Pad, &default, true));
        assert!(build.ignores_tablet_key(DeviceKind::Pad, &action, false));
        assert!(build.ignores_tablet_key(DeviceKind::Pad, &binding, false));
        assert!(!build.ignores_tablet_key(DeviceKind::Pad, &default, false));
    }
}
