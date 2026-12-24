use std::collections::BTreeSet;

use doctor_core::fix::Proposal;
use doctor_core::wm::base_name;
use doctor_core::{CheckError, Context, FixClass, Session, Severity};

use crate::compositor_exec::{Word, exec_words};
use crate::desktop::{at, finding};
use crate::session::World;
use crate::settings::shell_word;
use crate::wm_view::Place;

use super::super::parse::{Invocation, login_commands, xinput_property_words};
use super::COMMANDS;
use super::model::{Build, DeviceKind, DeviceSession, Model, Wacom};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Class {
    Mapping,
    Tool,
    Other,
}

#[derive(Debug, PartialEq, Eq)]
struct Counted {
    program: &'static str,
    class: Class,
}

fn counted(program: &str, args: &[Word]) -> Option<Counted> {
    match base_name(program) {
        "xsetwacom" => {
            let [verb, _, parameter, ..] = args else {
                return None;
            };
            if !matches!(verb.text.as_str(), "set" | "--set" | "-s") || parameter.text.is_empty() {
                return None;
            }
            let class = match parameter.text.to_ascii_lowercase().as_str() {
                "maptooutput" => Class::Mapping,
                "area" | "rotate" | "mode" | "pressurecurve" | "button" => Class::Tool,
                _ => Class::Other,
            };
            Some(Counted {
                program: "xsetwacom",
                class,
            })
        }
        "xinput" => {
            let verb = args.first()?.text.as_str();
            let mapping = match verb {
                "map-to-output" => true,
                "set-prop" | "set-float-prop" => {
                    xinput_property_words(args).is_some_and(|(_, property, _)| {
                        property.text == "Coordinate Transformation Matrix"
                    })
                }
                _ => false,
            };
            mapping.then_some(Counted {
                program: "xinput",
                class: Class::Mapping,
            })
        }
        _ => None,
    }
}

fn autostart(cx: &Context, home: &str) -> Result<Vec<Invocation>, CheckError> {
    let prefix = format!("{home}/.config/autostart/");
    let world = World::read(cx)?;
    let Some(session) = world
        .models
        .iter()
        .find(|model| model.spec.session == Session::I3)
    else {
        return Ok(Vec::new());
    };
    let mut commands = Vec::new();
    for item in doctor_core::session::autostart::evaluate(&world.inputs, session)? {
        if !item.started() {
            continue;
        }
        let Some(entry) = item.winner.filter(|entry| entry.path.starts_with(&prefix)) else {
            continue;
        };
        if let (Some(key), Some(command)) = (entry.keys.get("Exec"), entry.keys.string("Exec")) {
            let place = Place {
                path: entry.path,
                line: key.line,
                user: true,
            };
            commands.extend(
                exec_words(&command)
                    .into_iter()
                    .map(|(program, args)| (place.clone(), program, args)),
            );
        }
    }
    Ok(commands)
}

pub(super) fn find(cx: &Context, model: &Model) -> Result<Vec<Proposal>, CheckError> {
    let mut findings = Vec::new();
    for session in &model.sessions {
        let commands = match (session.session, model.home.as_deref()) {
            (Session::I3, Some(home)) => {
                let mut commands = login_commands(&cx.fs, Some(home))?;
                commands.extend(autostart(cx, home)?);
                commands
            }
            _ => Vec::new(),
        };
        let mut seen = BTreeSet::new();
        for (place, program, args) in session.window_commands.iter().chain(&commands) {
            let Some(command) = counted(program, args) else {
                continue;
            };
            let Some(proposal) = judge(session, model.wacom.as_ref(), place, args, &command) else {
                continue;
            };
            if seen.insert((&place.path, place.line)) {
                findings.push(proposal);
            }
        }
    }
    Ok(findings)
}

fn judge(
    session: &DeviceSession,
    driver: Option<&Wacom>,
    place: &Place,
    args: &[Word],
    counted: &Counted,
) -> Option<Proposal> {
    let command = std::iter::once(counted.program.to_owned())
        .chain(args.iter().map(|word| shell_word(&word.text)))
        .collect::<Vec<_>>()
        .join(" ");
    let mut evidence = vec![at(&place.path, Some(place.line), &command)];
    let (reason, advice) = match session.build {
        Build::Inputd { .. } => (
            "only reaches Xwayland and cannot configure sway's pen or touch hardware",
            concat!(
                "Configure the device in sway using map_to_output, map_to_region, ",
                "map_from_region, left_handed, tool_mode or calibration_matrix."
            ),
        ),
        Build::Flashback { .. }
            if counted.program == "xsetwacom" && driver.is_some_and(|driver| !driver.installed) =>
        {
            evidence.extend(driver.map(Wacom::evidence));
            (
                "finds no tablet because the X11 wacom driver is missing",
                "Install the X11 wacom driver.",
            )
        }
        Build::Flashback { fork } => {
            evidence.push(session.build.marker(DeviceKind::Tablet));
            if counted.program == "xsetwacom" {
                evidence.extend(driver.map(Wacom::evidence));
            }
            match (fork, counted.class) {
                (false, Class::Mapping) => (
                    "loses its mapping when stock Flashback rewrites matrices on device add or monitor change",
                    "Even exec_always only reruns on a window manager reload.",
                ),
                (true, Class::Mapping) => {
                    let mappings: Vec<_> = session
                        .devices
                        .iter()
                        .filter_map(|device| {
                            let (output, _) = device.mapping()?;
                            Some(output.evidence(&device.schema))
                        })
                        .collect();
                    if mappings.is_empty() {
                        return None;
                    }
                    evidence.extend(mappings);
                    (
                        "can lose to a GNOME output mapping reapplied by Flashback",
                        "Review the GNOME output mapping. Configuration files cannot show whether the command targets the same device.",
                    )
                }
                (true, Class::Tool) => (
                    "can lose to the tablet tool settings Flashback reapplies on every device add",
                    "Use the GNOME tablet tool settings.",
                ),
                _ => return None,
            }
        }
    };
    Some(Proposal::manual(finding(
        COMMANDS,
        Severity::Warning,
        FixClass::ReportOnly,
        &[session.session],
        format!("{command} {reason}"),
        evidence,
        advice,
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use doctor_core::RootFs;
    use doctor_core::testutil::TempTree;
    use doctor_core::wm::World as WmWorld;

    use crate::input::parse::{user_commands, user_device_commands};
    use crate::wm_view::WmConfig;

    #[test]
    fn switch_commands_use_the_binding_reader_and_respect_unbinding() {
        let tree = TempTree::new();
        let path = "/fixture/user/.config/regolith3/sway/config";
        tree.file(
            path,
            "mode tablet {\n\
             bindswitch --locked --no-warn tablet:on exec --no-startup-id env DISPLAY=:0 /usr/bin/xsetwacom -s 27 MapToOutput DP-9\n\
             bindswitch tablet:off exec xinput map-to-output 9 DP-2\n\
             unbindswitch tablet:off\n\
             bindgesture --exact swipe:3:left exec xinput map-to-output 9 DP-3\n}\n",
        );
        let fs = RootFs::new(tree.root()).unwrap();
        let config =
            WmConfig::new(&WmWorld::read(&fs, Some("/fixture/user")).config(&fs, Session::Sway));
        assert!(user_commands(&config).is_empty());
        let commands = user_device_commands(&config);
        let [(place, program, args)] = commands.as_slice() else {
            panic!("expected only the retained switch binding, got {commands:?}");
        };
        assert_eq!((place.path.as_str(), place.line), (path, 2));
        assert_eq!(
            counted(program, args),
            Some(Counted {
                program: "xsetwacom",
                class: Class::Mapping,
            }),
        );
    }

    #[test]
    fn recognizes_only_direct_pen_and_touch_command_forms() {
        let cases = [
            (
                "--no-startup-id env PEN_SEAT=desk /usr/bin/xsetwacom --set 26 maptoOUTPUT DP-8",
                Some(("xsetwacom", Class::Mapping)),
            ),
            (
                "xsetwacom -s 34 PressureCurve 0 0 100 100",
                Some(("xsetwacom", Class::Tool)),
            ),
            (
                "xsetwacom set 28 ButtonMap 2 6",
                Some(("xsetwacom", Class::Other)),
            ),
            (
                "xinput map-to-output 9 DP-1",
                Some(("xinput", Class::Mapping)),
            ),
            (
                "xinput set-prop 9 'Coordinate Transformation Matrix' 1 0 0 0 1 0 0 0 1",
                Some(("xinput", Class::Mapping)),
            ),
            (
                "xinput set-float-prop 9 'Coordinate Transformation Matrix' 1 0 0 0 1 0 0 0 1",
                Some(("xinput", Class::Mapping)),
            ),
            ("xinput set-prop 9 'libinput Left Handed Enabled' 1", None),
            ("xsetwacom set 38", None),
            ("xsetwacom-local set 29 Area", None),
            ("sh -c 'xsetwacom set 29 Area'", None),
        ];
        for (text, expected) in cases {
            let commands = exec_words(text);
            assert_eq!(commands.len(), 1, "{text}");
            let (program, args) = &commands[0];
            assert_eq!(
                counted(program, args).map(|item| (item.program, item.class)),
                expected,
                "{text}"
            );
        }
    }
}
