//! The values the inputd and Flashback mirrors write, and their GSettings origins.

use std::fmt;

use doctor_core::fix::{Command, Reason, Repair};
use doctor_core::gsettings::{Key, Resolved, Schema, SessionInfo, Settings};
use doctor_core::gvariant::Value;
use doctor_core::{Evidence, Session};

use crate::settings::{note, origin_evidence, restore_command, set_command};

pub(super) const TOUCHPAD: &str = "org.gnome.desktop.peripherals.touchpad";
const MOUSE: &str = "org.gnome.desktop.peripherals.mouse";
const KEYBOARD: &str = "org.gnome.desktop.peripherals.keyboard";
const TWO_FINGER: &str = "two-finger-scrolling-enabled";
const EDGE: &str = "edge-scrolling-enabled";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Device {
    Touchpad,
    Pointer,
    Keyboard,
}

impl Device {
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Touchpad => "touchpad",
            Self::Pointer => "pointer",
            Self::Keyboard => "keyboard",
        }
    }

    fn schema(self) -> &'static str {
        match self {
            Self::Touchpad => TOUCHPAD,
            Self::Pointer => MOUSE,
            Self::Keyboard => KEYBOARD,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Property {
    Tap,
    Scroll,
    Dwt,
    Events,
    Drag,
    DragLock,
    Middle,
    Left,
    Click,
    Speed,
    Natural,
    Profile,
    Rate,
    Delay,
}

impl Property {
    fn key(self) -> &'static str {
        match self {
            Self::Tap => "tap-to-click",
            Self::Scroll => TWO_FINGER,
            Self::Dwt => "disable-while-typing",
            Self::Events => "send-events",
            Self::Drag => "tap-and-drag",
            Self::DragLock => "tap-and-drag-lock",
            Self::Middle => "middle-click-emulation",
            Self::Left => "left-handed",
            Self::Click => "click-method",
            Self::Speed => "speed",
            Self::Natural => "natural-scroll",
            Self::Profile => "accel-profile",
            Self::Rate => "repeat",
            Self::Delay => "delay",
        }
    }

    fn applies(self, device: Device) -> bool {
        match self {
            Self::Rate | Self::Delay => device == Device::Keyboard,
            Self::Left | Self::Speed | Self::Natural | Self::Profile => device != Device::Keyboard,
            _ => device == Device::Touchpad,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum SettingValue {
    Bool(bool),
    Number(f64),
    Integer(u32),
    Choice(&'static str),
}

impl fmt::Display for SettingValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Bool(value) => f.write_str(if *value { "enabled" } else { "disabled" }),
            Self::Number(value) => write!(f, "{value}"),
            Self::Integer(value) => write!(f, "{value}"),
            Self::Choice(value) => f.write_str(value),
        }
    }
}

pub(super) struct Setting<'a> {
    schema: &'a Schema,
    key: &'a Key,
    resolved: Resolved,
}

impl Setting<'_> {
    pub(super) fn evidence(&self) -> Evidence {
        let mut text = note(&self.schema.id, &self.key.name, &self.resolved.value);
        if self.resolved.locked {
            text.push_str(" (locked)");
        }
        origin_evidence(&self.resolved.origin, text)
    }
}

pub(super) struct Mirror<'a> {
    pub(super) settings: &'a Settings,
    pub(super) session: &'a SessionInfo,
}

impl<'a> Mirror<'a> {
    fn setting(&self, device: Device, name: &str) -> Option<Setting<'a>> {
        let (schema, key) = self.settings.key(device.schema(), name)?;
        let path = schema.path.as_deref()?;
        let resolved = self
            .settings
            .resolve(schema, path, key, &self.session.desktops);
        Some(Setting {
            schema,
            key,
            resolved,
        })
    }

    /// A property the mirror writes, with the keys that determine the result.
    pub(super) fn effective(
        &self,
        device: Device,
        property: Property,
    ) -> Option<(SettingValue, Vec<Setting<'a>>)> {
        use Property::*;
        if !property.applies(device) {
            return None;
        }
        let first = self.setting(device, property.key())?;
        let mut extra = None;
        let value = match (property, &first.resolved.value) {
            (Scroll, Value::Bool(two_finger)) => {
                let edge = self.setting(device, EDGE)?;
                let Value::Bool(edge_on) = edge.resolved.value else {
                    return None;
                };
                extra = Some(edge);
                SettingValue::Choice(if *two_finger {
                    "two_finger"
                } else if edge_on {
                    "edge"
                } else {
                    "none"
                })
            }
            (Rate, Value::Bool(false)) => SettingValue::Integer(0),
            (Rate, Value::Bool(true)) => {
                let interval = self.setting(device, "repeat-interval")?;
                let Value::Uint32(ms) = interval.resolved.value else {
                    return None;
                };
                extra = Some(interval);
                SettingValue::Integer(repeat_rate(ms))
            }
            (Left, Value::String(nick)) => SettingValue::Bool(match nick.as_str() {
                "left" => true,
                "right" => false,
                "mouse" => {
                    let mouse = self.setting(Device::Pointer, "left-handed")?;
                    let Value::Bool(left) = mouse.resolved.value else {
                        return None;
                    };
                    extra = Some(mouse);
                    left
                }
                _ => return None,
            }),
            (Profile | Click, Value::String(nick)) if nick == "default" => {
                if self.session.session == Session::Sway {
                    return None;
                }
                SettingValue::Choice("default")
            }
            (Profile, Value::String(nick)) => SettingValue::Choice(match nick.as_str() {
                "flat" => "flat",
                "adaptive" => "adaptive",
                _ => return None,
            }),
            (Click, Value::String(nick)) => SettingValue::Choice(match nick.as_str() {
                "areas" => "button_areas",
                "fingers" => "clickfinger",
                "none" => "none",
                _ => return None,
            }),
            (Events, Value::String(nick)) => SettingValue::Choice(match nick.as_str() {
                "enabled" => "enabled",
                "disabled" => "disabled",
                "disabled-on-external-mouse" => "disabled_on_external_mouse",
                _ => return None,
            }),
            (Speed, Value::Double(speed)) => SettingValue::Number(*speed),
            (Delay, Value::Uint32(ms)) => SettingValue::Integer(*ms),
            (Tap | Dwt | Drag | DragLock | Middle | Left | Natural, Value::Bool(flag)) => {
                SettingValue::Bool(*flag)
            }
            _ => return None,
        };
        Some((value, std::iter::once(first).chain(extra).collect()))
    }

    pub(super) fn repair(&self, changes: &[(Device, Property, SettingValue)]) -> Repair {
        let mut desired_keys = Vec::new();
        let mut commands = Vec::new();
        let mut undo = Vec::new();
        let mut locked = !self.settings.profile.first_writable();
        for &(device, property, wanted) in changes {
            let Some(values) = desired(device, property, wanted) else {
                return Repair::None;
            };
            for (name, value) in values {
                if let Some((_, _, earlier)) = desired_keys
                    .iter()
                    .find(|(d, key, _)| *d == device && *key == name)
                {
                    if *earlier != value {
                        return Repair::None;
                    }
                    continue;
                }
                desired_keys.push((device, name, value.clone()));
                let Some(setting) = self.setting(device, name) else {
                    return Repair::None;
                };
                if setting.resolved.value == value {
                    continue;
                }
                if setting.key.check_strict(&value).is_err() {
                    return Repair::None;
                }
                locked |= setting.resolved.locked;
                let path = setting.schema.path.as_deref().expect("non-relocatable key");
                commands.push(set_command(setting.schema, path, name, &value));
                undo.push(restore_command(
                    self.settings,
                    setting.schema,
                    path,
                    setting.key,
                ));
            }
        }
        if commands.is_empty() {
            Repair::None
        } else if locked {
            Repair::Refused(Reason::Locked)
        } else {
            Repair::Command(Command {
                command: commands.join(" && "),
                undo: Some(undo.join(" && ")),
            })
        }
    }
}

fn repeat_rate(interval: u32) -> u32 {
    (1000 / interval.max(1)).max(1)
}

fn desired(
    device: Device,
    property: Property,
    wanted: SettingValue,
) -> Option<Vec<(&'static str, Value)>> {
    use Property::*;
    let s = |nick: &str| Value::String(nick.to_owned());
    let first = match (property, wanted) {
        (Scroll, SettingValue::Choice("two_finger")) => Value::Bool(true),
        (Scroll, SettingValue::Choice(choice @ ("edge" | "none"))) => {
            return Some(vec![
                (TWO_FINGER, Value::Bool(false)),
                (EDGE, Value::Bool(choice == "edge")),
            ]);
        }
        (Rate, SettingValue::Integer(0)) => Value::Bool(false),
        (Rate, SettingValue::Integer(rate)) => {
            let interval = 1000 / rate;
            return (repeat_rate(interval) == rate).then(|| {
                vec![
                    ("repeat", Value::Bool(true)),
                    ("repeat-interval", Value::Uint32(interval)),
                ]
            });
        }
        (Left, SettingValue::Bool(flag)) if device == Device::Touchpad => {
            s(if flag { "left" } else { "right" })
        }
        (Click, SettingValue::Choice("button_areas")) => s("areas"),
        (Click, SettingValue::Choice("clickfinger")) => s("fingers"),
        (Events, SettingValue::Choice("disabled_on_external_mouse")) => {
            s("disabled-on-external-mouse")
        }
        (Profile | Click | Events, SettingValue::Choice(nick)) => s(nick),
        (Tap | Dwt | Drag | DragLock | Middle | Left | Natural, SettingValue::Bool(flag)) => {
            Value::Bool(flag)
        }
        (Speed, SettingValue::Number(speed)) => Value::Double(speed),
        (Delay, SettingValue::Integer(ms)) => Value::Uint32(ms),
        _ => return None,
    };
    Some(vec![(property.key(), first)])
}

#[cfg(test)]
mod tests {
    use super::*;
    use doctor_core::RootFs;
    use doctor_core::gsettings::sessions;
    use doctor_core::testutil::TempTree;

    #[test]
    fn repair_leaves_an_already_matching_key_unchanged() {
        let tree = TempTree::new();
        tree.file("/usr/share/glib-2.0/schemas/gschemas.compiled", "")
            .file(
                "/usr/share/glib-2.0/schemas/touchpad.gschema.xml",
                "<schemalist>
  <schema id='org.gnome.desktop.peripherals.touchpad' path='/org/gnome/desktop/peripherals/touchpad/'>
    <key name='tap-to-click' type='b'><default>true</default></key>
  </schema>
</schemalist>",
            );
        let fs = RootFs::new(tree.root()).unwrap();
        let settings = Settings::load(&fs, Some("/home/user")).unwrap();
        let sessions = sessions(&fs).unwrap();
        let session = sessions
            .iter()
            .find(|s| s.session == Session::Sway)
            .unwrap();
        let mirror = Mirror {
            settings: &settings,
            session,
        };
        let repair = mirror.repair(&[(Device::Touchpad, Property::Tap, SettingValue::Bool(true))]);
        assert!(matches!(repair, Repair::None));
    }

    #[test]
    fn repeat_repairs_have_to_round_trip() {
        let wanted = |rate| {
            desired(
                Device::Keyboard,
                Property::Rate,
                SettingValue::Integer(rate),
            )
        };
        assert_eq!(wanted(0).unwrap(), [("repeat", Value::Bool(false))]);
        assert_eq!(
            wanted(50).unwrap()[1],
            ("repeat-interval", Value::Uint32(20))
        );
        assert_eq!(
            wanted(1000).unwrap()[1],
            ("repeat-interval", Value::Uint32(1))
        );
        assert!(wanted(400).is_none());
        assert!(wanted(1001).is_none());
        assert_eq!(repeat_rate(0), 1000);
        assert_eq!(repeat_rate(2000), 1);
    }

    #[test]
    fn touchpad_handedness_has_its_own_key() {
        let wanted = |device| desired(device, Property::Left, SettingValue::Bool(true)).unwrap();
        assert_eq!(
            wanted(Device::Touchpad),
            [("left-handed", Value::String("left".into()))]
        );
        assert_eq!(
            wanted(Device::Pointer),
            [("left-handed", Value::Bool(true))]
        );
    }
}
