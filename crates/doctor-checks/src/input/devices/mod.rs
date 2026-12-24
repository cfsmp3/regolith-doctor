//! Device settings applied by Flashback and regolith-inputd.

mod commands;
mod model;

use std::collections::HashMap;

use doctor_core::fix::{Command, Proposal, Repair};
use doctor_core::gsettings::{Origin, Settings};
use doctor_core::gvariant::Value;
use doctor_core::registry::CheckRun;
use doctor_core::{
    Area, Check, CheckError, CheckId, CheckInfo, Context, Evidence, Finding, FixClass, Judged,
    Severity,
};

use crate::desktop::{Desktop, at, finding};
use crate::settings::{fix_summary, note, origin_evidence, reset_command, restore_command};
use crate::wm_view::{InputMapping, InputSetting};

use self::model::{Build, Device, DeviceKind, DeviceSession, Model, Setting};

const TABLET: CheckId = CheckId::new(Area::Input, 6);
const TOUCHSCREEN: CheckId = CheckId::new(Area::Input, 7);
const TRACKBALL: CheckId = CheckId::new(Area::Input, 8);
const COMMANDS: CheckId = CheckId::new(Area::Input, 9);

#[derive(Clone, Copy)]
enum DeviceCheck {
    Tablet,
    Touchscreen,
    Trackball,
    Commands,
}

impl DeviceCheck {
    fn evaluate(self, cx: &Context, run: &mut CheckRun) -> Result<Vec<Proposal>, CheckError> {
        let model = run.model(|| Model::read(&mut Desktop::load(cx)?))?;
        match self {
            Self::Tablet => Ok(tablets(model)),
            Self::Touchscreen => Ok(touchscreens(model)),
            Self::Trackball => Ok(trackballs(model)),
            Self::Commands => commands::find(cx, model),
        }
    }
}

impl Check for DeviceCheck {
    fn info(&self) -> CheckInfo {
        let (id, title, fix_class) = match self {
            Self::Tablet => (
                TABLET,
                "Tablet settings have no effect in a session",
                FixClass::ReportOnly,
            ),
            Self::Touchscreen => (
                TOUCHSCREEN,
                "Touchscreen mapping differs from the session configuration",
                FixClass::Guided,
            ),
            Self::Trackball => (
                TRACKBALL,
                "Trackball settings have limited effect or override sway configuration",
                FixClass::ReportOnly,
            ),
            Self::Commands => (
                COMMANDS,
                "Pen and touch commands do not take effect as configured",
                FixClass::ReportOnly,
            ),
        };
        CheckInfo {
            id,
            title,
            sessions: super::BOTH,
            fix_class,
        }
    }

    fn run(&self, cx: &Context) -> Result<Vec<Finding>, CheckError> {
        Ok(self.judge(cx)?.findings)
    }

    fn judge(&self, cx: &Context) -> Result<Judged, CheckError> {
        self.judge_in(cx, &mut CheckRun::default())
    }

    fn judge_in(&self, cx: &Context, run: &mut CheckRun) -> Result<Judged, CheckError> {
        let findings = self
            .evaluate(cx, run)?
            .into_iter()
            .map(|row| row.finding)
            .collect();
        let model = run.model(|| Model::read(&mut Desktop::load(cx)?))?;
        Ok(Judged {
            findings,
            unjudged: model.unjudged.clone(),
        })
    }

    fn has_commands(&self) -> bool {
        matches!(self, Self::Touchscreen)
    }

    fn fixes(&self, cx: &Context) -> Result<Vec<Proposal>, CheckError> {
        self.fixes_in(cx, &mut CheckRun::default())
    }

    fn fixes_in(&self, cx: &Context, run: &mut CheckRun) -> Result<Vec<Proposal>, CheckError> {
        self.evaluate(cx, run)
    }
}

pub(crate) fn checks() -> Vec<Box<dyn Check>> {
    [
        DeviceCheck::Tablet,
        DeviceCheck::Touchscreen,
        DeviceCheck::Trackball,
        DeviceCheck::Commands,
    ]
    .into_iter()
    .map(|check| Box::new(check) as Box<dyn Check>)
    .collect()
}

fn key_names(keys: &[&Setting]) -> String {
    keys.iter()
        .map(|key| key.name)
        .collect::<Vec<_>>()
        .join(", ")
}

fn tablets(model: &Model) -> Vec<Proposal> {
    let mut findings = Vec::new();
    for session in &model.sessions {
        let has_driver = model.wacom.as_ref().is_some_and(|driver| driver.installed);
        for device in session.devices.iter().filter(|device| {
            matches!(
                device.kind,
                DeviceKind::Tablet | DeviceKind::Stylus | DeviceKind::Pad
            )
        }) {
            let keys: Vec<_> = device
                .keys
                .iter()
                .filter(|key| {
                    session
                        .build
                        .ignores_tablet_key(device.kind, key, has_driver)
                })
                .collect();
            if keys.is_empty() {
                continue;
            }
            let mut evidence: Vec<_> = keys
                .iter()
                .map(|key| key.evidence(&device.schema))
                .collect();
            evidence.push(session.build.marker(device.kind));
            evidence.extend(session.build.sync_stop());
            if matches!(
                (session.build, device.kind),
                (Build::Flashback { fork: true }, DeviceKind::Pad)
            ) {
                evidence.extend(model.wacom.as_ref().map(model::Wacom::evidence));
            }
            let mut message = format!(
                "The session does not apply {} at {}",
                key_names(&keys),
                device.path
            );
            if matches!(session.build, Build::Flashback { fork: false })
                && keys.iter().any(|key| key.name == "output")
            {
                message.push_str(concat!(
                    ". The pen stays mapped to the whole desktop: stock Flashback ",
                    "resets its matrix on each device add and monitor change"
                ));
            }
            findings.push(Proposal::manual(finding(
                TABLET,
                Severity::Warning,
                FixClass::ReportOnly,
                &[session.session],
                message,
                evidence,
                "Configure the tablet in the session that will use it.",
            )));
        }
    }
    findings
}

fn touchscreens(model: &Model) -> Vec<Proposal> {
    let mut findings = Vec::new();
    for session in &model.sessions {
        let mapped: Vec<_> = session
            .devices
            .iter()
            .filter(|device| device.kind == DeviceKind::Touchscreen)
            .filter_map(|device| {
                let (output, length) = device.mapping()?;
                Some((device, output, length))
            })
            .collect();
        for &(device, output, length) in &mapped {
            let reason = match session.build {
                Build::Inputd { touch: false, .. } => {
                    "sway keeps its default mapping because inputd has no touchscreen handler"
                }
                Build::Flashback { fork: false } if length > 3 => {
                    "stock Flashback accepts exactly three values and leaves the touchscreen mapped to the whole desktop"
                }
                _ => continue,
            };
            let mut evidence = vec![output.evidence(&device.schema)];
            if let Some(sync_stop) = session.build.sync_stop() {
                evidence.push(sync_stop);
            } else {
                evidence.push(session.build.marker(device.kind));
            }
            findings.push(Proposal::manual(finding(
                TOUCHSCREEN,
                Severity::Warning,
                FixClass::ReportOnly,
                &[session.session],
                format!("{} output is ignored: {reason}", device.path),
                evidence,
                "Review the touchscreen mapping for this session.",
            )));
        }
        if let Build::Inputd { touch: true, .. } = session.build {
            for input in &model.sway_inputs {
                if !matches!(input.key.as_str(), "map_to_output" | "map_to_region") {
                    continue;
                }
                let all = matches!(input.identifier.as_str(), "type:touch" | "*");
                let id = touch_identifier(&input.identifier);
                let addressed: Vec<_> = mapped
                    .iter()
                    .filter(|(device, _, _)| all || id.as_deref() == Some(device.touch_id()))
                    .map(|&(device, output, _)| (device, output))
                    .collect();
                if !addressed.is_empty() {
                    let settings = model.settings.as_ref().expect("settings for active sway");
                    findings.push(touch_override(session, input, &addressed, settings));
                }
            }
            findings.extend(superseded_mappings(session, &model.sway_mappings));
        }
    }
    findings
}

fn valid_mapping(input: &InputMapping) -> bool {
    fn integer(text: &str) -> bool {
        let digits = text.strip_prefix(['-', '+']).unwrap_or(text);
        !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit())
    }

    fn positive_integer(text: &str) -> bool {
        integer(text)
            && !text.starts_with('-')
            && text.bytes().any(|byte| matches!(byte, b'1'..=b'9'))
    }

    match (input.directive.as_str(), input.args.as_slice()) {
        ("map_to_output", [_]) => true,
        ("map_to_region", [x, y, width, height]) => {
            integer(x) && integer(y) && positive_integer(width) && positive_integer(height)
        }
        _ => false,
    }
}

fn superseded_mappings(session: &DeviceSession, inputs: &[InputMapping]) -> Vec<Proposal> {
    let automatic: HashMap<_, _> = session
        .devices
        .iter()
        .filter(|device| device.kind == DeviceKind::Touchscreen && device.mapping().is_none())
        .filter_map(|device| Some((device.touch_id(), (device, device.key("output")?))))
        .collect();
    let mut winners = HashMap::new();
    let mut findings = Vec::new();
    for input in inputs.iter().rev().filter(|input| valid_mapping(input)) {
        let winner = *winners.entry(input.identifier.as_str()).or_insert(input);
        if !input.place.user || input.directive == winner.directive {
            continue;
        }
        let Some((device, output)) =
            touch_identifier(&input.identifier).and_then(|id| automatic.get(id.as_str()))
        else {
            continue;
        };
        let line_evidence = |mapping: &InputMapping| {
            at(&mapping.place.path, Some(mapping.place.line), &mapping.text)
        };
        let output_note = note(&device.schema, output.name, &output.resolved.value);
        findings.push(Proposal::manual(finding(
            TOUCHSCREEN,
            Severity::Warning,
            FixClass::ReportOnly,
            &[session.session],
            format!(
                "{} at {}:{} is superseded by {} at {}:{}",
                input.text,
                input.place.path,
                input.place.line,
                winner.text,
                winner.place.path,
                winner.place.line,
            ),
            vec![
                line_evidence(input),
                line_evidence(winner),
                origin_evidence(
                    &output.resolved.origin,
                    format!("{output_note} (automatic)"),
                ),
                session.build.marker(DeviceKind::Touchscreen),
            ],
            "Keep the directive for the touchscreen mapping mode you want.",
        )));
    }
    findings.reverse();
    findings
}

fn touch_identifier(identifier: &str) -> Option<String> {
    let (vendor, product, _) = named_identifier(identifier)?;
    let vendor = u16::try_from(vendor).ok()?;
    let product = u16::try_from(product).ok()?;
    Some(format!("{vendor:04x}:{product:04x}"))
}

fn named_identifier(identifier: &str) -> Option<(u32, u32, &str)> {
    let mut fields = identifier.splitn(3, ':');
    let decimal = |field: &str| {
        field
            .bytes()
            .all(|byte| byte.is_ascii_digit())
            .then(|| field.parse::<u32>().ok())
            .flatten()
    };
    let vendor = decimal(fields.next()?)?;
    let product = decimal(fields.next()?)?;
    let name = fields.next()?.trim();
    (!name.is_empty()).then_some((vendor, product, name))
}

type ResolvedOutput<'a> = (&'a Device, &'a Setting);

fn touchscreen_repair(settings: &Settings, addressed: &[ResolvedOutput<'_>]) -> Repair {
    if addressed.is_empty()
        || addressed.iter().any(|(_, output)| {
            !matches!(output.resolved.origin, Origin::User { .. }) || output.resolved.locked
        })
    {
        return Repair::None;
    }
    let schema = settings
        .schema(DeviceKind::Touchscreen.schema())
        .expect("resolved touchscreen schema");
    let key = &schema.keys["output"];
    let mut reset = Vec::new();
    let mut undo = Vec::new();
    for (device, output) in addressed {
        reset.push(reset_command(schema, &device.path, output.name));
        undo.push(restore_command(settings, schema, &device.path, key));
    }
    Repair::Command(Command {
        command: reset.join(" && "),
        undo: Some(undo.join(" && ")),
    })
}

fn input_line(input: &InputSetting) -> String {
    format!("input {} {} {}", input.identifier, input.key, input.value)
}

fn input_evidence(input: &InputSetting) -> Evidence {
    at(&input.place.path, Some(input.place.line), input_line(input))
}

fn touch_override(
    session: &DeviceSession,
    input: &InputSetting,
    addressed: &[ResolvedOutput<'_>],
    settings: &Settings,
) -> Proposal {
    let mut evidence = vec![
        input_evidence(input),
        session.build.marker(DeviceKind::Touchscreen),
    ];
    evidence.extend(
        addressed
            .iter()
            .map(|(device, output)| output.evidence(&device.schema)),
    );
    let repair = touchscreen_repair(settings, addressed);
    let (class, advice) = if repair == Repair::None {
        (
            FixClass::ReportOnly,
            "Review the GNOME touchscreen output settings.".to_owned(),
        )
    } else {
        let steps = fix_summary(&repair, "");
        (
            FixClass::Guided,
            format!("Resetting output also removes the touchscreen's X11 mapping. {steps}"),
        )
    };
    Proposal {
        finding: finding(
            TOUCHSCREEN,
            Severity::Warning,
            class,
            &[session.session],
            format!(
                "{} is overridden by GNOME touchscreen output when inputd reapplies the mapping",
                input_line(input)
            ),
            evidence,
            advice,
        ),
        repair,
    }
}

fn trackballs(model: &Model) -> Vec<Proposal> {
    let mut findings = Vec::new();
    for session in &model.sessions {
        if let Some(device) = session.trackball() {
            let set = device.keys.iter().filter(|key| key.set);
            match session.build {
                Build::Inputd {
                    trackball: false, ..
                } => {
                    findings.extend(trackball_keys(
                        session,
                        device,
                        set.collect(),
                        Severity::Warning,
                        "are ignored because inputd has no trackball handler",
                    ));
                }
                Build::Flashback { .. } => {
                    let (ignored, name_only) = set.partition(|key| {
                        matches!(
                            key.name,
                            "scroll-wheel-emulation-button-lock" | "middle-click-emulation"
                        )
                    });
                    findings.extend(trackball_keys(
                        session,
                        device,
                        ignored,
                        Severity::Warning,
                        "are ignored by Flashback on X11",
                    ));
                    findings.extend(trackball_keys(session, device, name_only, Severity::Info,
                        concat!("only affect X11 pointer devices whose names contain trackball, ignoring ASCII case. ",
                                "Files cannot establish whether such a device is present")));
                }
                Build::Inputd {
                    trackball: true, ..
                } => {}
            }
        }
        if let Build::Inputd {
            trackball: true, ..
        } = session.build
        {
            findings.extend(
                model
                    .sway_inputs
                    .iter()
                    .filter_map(|input| trackball_override(session, input)),
            );
        }
    }
    findings
}

fn trackball_keys(
    session: &DeviceSession,
    device: &Device,
    keys: Vec<&Setting>,
    severity: Severity,
    reason: &str,
) -> Option<Proposal> {
    if keys.is_empty() {
        return None;
    }
    let mut evidence: Vec<_> = keys
        .iter()
        .map(|key| key.evidence(&device.schema))
        .collect();
    evidence.push(session.build.marker(DeviceKind::Trackball));
    Some(Proposal::manual(finding(
        TRACKBALL,
        severity,
        FixClass::ReportOnly,
        &[session.session],
        format!("Trackball keys {} {reason}", key_names(&keys)),
        evidence,
        format!("Review the GNOME trackball settings: {}.", key_names(&keys)),
    )))
}

fn trackball_override(session: &DeviceSession, input: &InputSetting) -> Option<Proposal> {
    let scroll = matches!(
        input.key.as_str(),
        "scroll_method" | "scroll_button" | "scroll_button_lock"
    );
    let selector = input.identifier.as_str();
    let severity = if matches!(selector, "type:pointer" | "*") {
        if !scroll {
            return None;
        }
        Severity::Info
    } else {
        if !named_identifier(selector)
            .is_some_and(|(_, _, name)| name.to_ascii_lowercase().contains("trackball"))
        {
            return None;
        }
        Severity::Warning
    };
    let key = match input.key.as_str() {
        "scroll_method" | "scroll_button" => "scroll-wheel-emulation-button",
        "scroll_button_lock" => "scroll-wheel-emulation-button-lock",
        "middle_emulation" => "middle-click-emulation",
        "accel_profile" if session.sends_profile() => "accel-profile",
        _ => return None,
    };
    let mut evidence = vec![
        input_evidence(input),
        session.build.marker(DeviceKind::Trackball),
    ];
    let setting = session
        .trackball()
        .and_then(|device| device.key(key).map(|key| (device, key)));
    if let Some((device, setting)) = setting {
        evidence.push(setting.evidence(&device.schema));
        if key == "accel-profile"
            && matches!(&setting.resolved.value, Value::String(value) if value == "default")
        {
            evidence.extend(session.mouse_profile_evidence());
        }
    }
    let detail = if severity == Severity::Info {
        "if any trackball is present; files cannot identify connected devices"
    } else {
        "for that trackball"
    };
    Some(Proposal::manual(finding(
        TRACKBALL,
        severity,
        FixClass::ReportOnly,
        &[session.session],
        format!(
            "{} loses to inputd's per-device settings {detail}",
            input_line(input)
        ),
        evidence,
        format!("Use the GNOME trackball {key} setting."),
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use doctor_core::gsettings::Resolved;
    use doctor_core::gvariant::Type;
    use doctor_core::testutil::{TempTree, gvdb, variant};
    use doctor_core::{RootFs, Session};

    #[test]
    fn standalone_touchscreen_check_reports_an_ignored_output() {
        let tree = TempTree::new();
        let schema = DeviceKind::Touchscreen.schema();
        let output = Value::Array(
            Type::parse("as").unwrap(),
            ["ORIEL", "Foldout", "d271", "DVI-D-7"]
                .map(|part| Value::String(part.into()))
                .to_vec(),
        );
        tree.file(
            "/var/lib/dpkg/status",
            "Package: regolith-session-flashback\nStatus: install ok installed\nArchitecture: amd64\nVersion: 1.0\n",
        )
        .file(
            "/usr/share/xsessions/regolith-x11.desktop",
            "[Desktop Entry]\nName=Regolith / X11\nExec=/usr/bin/regolith-session-x11-launch\n",
        )
        .file(
            "/usr/share/gnome-session/sessions/regolith-x11.session",
            "[GNOME Session]\nRequiredComponents=gnome-flashback;i3;\n",
        )
        .file("/usr/share/glib-2.0/schemas/gschemas.compiled", "")
        .file(
            "/usr/share/glib-2.0/schemas/devices.gschema.xml",
            format!(
                "<schemalist><schema id=\"{schema}\"><key name=\"output\" type=\"as\"><default>[]</default></key></schema>\
                 <schema id=\"org.gnome.gnome-flashback\" path=\"/org/gnome/gnome-flashback/\"><key name=\"input-settings\" type=\"b\"><default>true</default></key></schema></schemalist>"
            ),
        )
        .file(
            "/fixture/user/.config/dconf/user",
            gvdb(
                &[(
                    "/org/gnome/desktop/peripherals/touchscreens/25ae:d271/output",
                    variant(&output),
                )],
                &[],
            ),
        );
        let mut cx = Context::new(RootFs::new(tree.root()).unwrap());
        cx.home = Some("/fixture/user".into());
        let check = DeviceCheck::Touchscreen;
        let findings = check.run(&cx).unwrap();
        let [finding] = findings.as_slice() else {
            panic!("expected one ignored output, got {findings:?}");
        };
        assert!(finding.message.contains("25ae:d271/ output is ignored"));
        assert_eq!(finding.sessions, [Session::I3]);
        let proposals = check.fixes(&cx).unwrap();
        let [proposal] = proposals.as_slice() else {
            panic!("expected one proposal, got {}", proposals.len());
        };
        assert_eq!(proposal.finding.message, finding.message);
        assert_eq!(proposal.repair, Repair::None);
    }

    fn mapping_findings(config: &str, included: &str, mapped: bool) -> Vec<Proposal> {
        use crate::wm_view::WmConfig;
        use doctor_core::gsettings::SessionInfo;
        use doctor_core::wm::World;

        let tree = TempTree::new();
        tree.file("/fixture/user/.config/regolith3/sway/config", config);
        tree.file("/etc/regolith/sway/system-mapping", included);
        let schema = DeviceKind::Touchscreen.schema();
        let path = "/org/gnome/desktop/peripherals/touchscreens/0001:0002/";
        let value = if mapped {
            ["EDID", "P", "S"]
        } else {
            ["", "", ""]
        };
        let output = Value::Array(
            Type::parse("as").unwrap(),
            value.map(|part| Value::String(part.into())).to_vec(),
        );
        tree.file("/usr/share/glib-2.0/schemas/gschemas.compiled", "");
        tree.file(
            "/usr/share/glib-2.0/schemas/touch.gschema.xml",
            format!("<schemalist><schema id=\"{schema}\"><key type=\"as\" name=\"output\"><default>[]</default></key></schema></schemalist>"),
        );
        let database = "/fixture/user/.config/dconf/user";
        tree.file(
            database,
            gvdb(&[(&format!("{path}output"), variant(&output))], &[]),
        );
        let fs = RootFs::new(tree.root()).unwrap();
        let settings = Settings::load(&fs, Some("/fixture/user")).unwrap();
        let wm = WmConfig::new(&World::read(&fs, Some("/fixture/user")).config(&fs, Session::Sway));
        let session = DeviceSession::read(
            &settings,
            &SessionInfo {
                session: Session::Sway,
                desktop_file: "",
                installed: true,
                desktops: Vec::new(),
                session_file: "",
                components: Vec::new(),
            },
            Build::Inputd {
                touch: true,
                tablet: false,
                trackball: false,
            },
            &[(DeviceKind::Touchscreen, path.into())],
            Vec::new(),
        );
        touchscreens(&Model {
            sessions: vec![session],
            wacom: None,
            sway_inputs: wm
                .pointer_inputs
                .into_iter()
                .filter(|line| line.place.user)
                .collect(),
            sway_mappings: wm.input_mappings,
            unjudged: Vec::new(),
            settings: Some(settings),
            home: Some("/fixture/user".into()),
        })
    }

    #[test]
    fn a_later_system_mapping_in_a_block_wins() {
        let findings = mapping_findings(
            "set $panel 1:2:Panel\ninput $panel map_to_output DP-1\ninclude /etc/regolith/sway/system-mapping\n",
            "input \"1:2:Panel\" {\nmap_to_region -5 -10 200 300\n}\n",
            false,
        );
        let [proposal] = findings.as_slice() else {
            panic!("expected one superseded mapping");
        };
        assert_eq!(proposal.repair, Repair::None);
        assert_eq!(proposal.finding.fixes[0].class, FixClass::ReportOnly);
        let evidence = &proposal.finding.evidence;
        assert_eq!(
            evidence[0].path.as_deref(),
            Some("/fixture/user/.config/regolith3/sway/config")
        );
        assert_eq!(evidence[0].line, Some(2));
        assert_eq!(
            evidence[1].path.as_deref(),
            Some("/etc/regolith/sway/system-mapping")
        );
        assert_eq!(evidence[1].line, Some(2));
        assert_eq!(
            evidence[2].path.as_deref(),
            Some("/fixture/user/.config/dconf/user")
        );
        assert!(evidence[2].note.as_ref().unwrap().contains("(automatic)"));
        assert_eq!(
            evidence[3].path.as_deref(),
            Some("/usr/bin/regolith-inputd")
        );
    }

    #[test]
    fn only_a_valid_final_directive_of_the_other_kind_for_the_same_identifier_wins() {
        let first = "input 1:2:Panel map_to_output DP-1\n";
        for line in [
            "input 1:2:Panel map_to_output DP-2",
            "input 1:2:Panel map_to_region 0 0 10",
            "input 1:2:Panel map_to_region 0 0 10 20 extra",
            "input 1:2:Panel map_to_region 0 0 10.5 20",
            "input 1:2:Panel map_to_region 0 0 0 20",
            "input 1:2:Panel map_to_region 0 0 10 -20",
            "input 1:2:Other map_to_region 0 0 10 20",
            "input type:touch map_to_region 0 0 10 20",
        ] {
            assert!(
                mapping_findings(&format!("{first}{line}\n"), "", false).is_empty(),
                "{line}"
            );
        }
        let mixed = format!(
            "{first}input 1:2:Panel map_to_region -4 -8 10 20\n\
             input 1:2:Panel map_to_output DP-2\n\
             input 1:2:Panel map_to_output DP-2 extra\n"
        );
        let findings = mapping_findings(&mixed, "", false);
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].finding.evidence[0].line, Some(2));
        assert_eq!(findings[0].finding.evidence[1].line, Some(3));
        assert!(
            mapping_findings(
                "input 1:2:Panel map_to_region 0 0 0 20\ninput 1:2:Panel map_to_output DP-2\n",
                "",
                false
            )
            .is_empty()
        );
        assert!(
            mapping_findings(
                "input type:touch map_to_region 0 0 10 20\ninput 1:2:Panel map_to_output DP-2\n",
                "",
                false
            )
            .is_empty()
        );
        assert!(
            mapping_findings(
                "input 5:7:Unknown map_to_region 0 0 10 20\ninput 5:7:Unknown map_to_output DP-2\n",
                "",
                false
            )
            .is_empty()
        );
    }

    #[test]
    fn a_mapped_gnome_output_uses_only_the_inputd_override_case() {
        let findings = mapping_findings(
            "input 1:2:Panel map_to_output DP-1\ninput 1:2:Panel map_to_region -1 -2 10 20\n",
            "",
            true,
        );
        assert_eq!(findings.len(), 2);
        assert!(
            findings
                .iter()
                .all(|proposal| matches!(proposal.repair, Repair::Command(_)))
        );
    }

    #[test]
    fn decimal_identifiers_keep_leading_hex_digits() {
        assert_eq!(
            touch_identifier("2837:18492:screen").as_deref(),
            Some("0b15:483c")
        );
        assert_eq!(
            touch_identifier("691:93:pen:usb").as_deref(),
            Some("02b3:005d")
        );
        for selector in [
            "type:touch",
            "*",
            "2837:18492:",
            "+2837:18492:screen",
            "65536:9:screen",
        ] {
            assert_eq!(touch_identifier(selector), None);
        }
    }

    #[test]
    fn reset_and_undo_include_every_path_or_are_both_withheld() {
        let tree = TempTree::new();
        let schema = DeviceKind::Touchscreen.schema();
        let first = "/org/gnome/desktop/peripherals/touchscreens/0001:0002/";
        let second = "/org/gnome/desktop/peripherals/touchscreens/0003:0004/";
        let user_path = "/fixture/user/.config/dconf/user";
        let value = Value::Array(
            Type::parse("as").unwrap(),
            vec![Value::String("monitor".to_owned())],
        );
        tree.file("/usr/share/glib-2.0/schemas/gschemas.compiled", "");
        tree.file("/usr/share/glib-2.0/schemas/touch.gschema.xml", format!(
            "<schemalist><schema id=\"{schema}\"><key type=\"as\" name=\"output\"><default>[]</default></key></schema></schemalist>"
        ));
        tree.file(
            user_path,
            gvdb(
                &[
                    (&format!("{first}output"), variant(&value)),
                    (&format!("{second}output"), variant(&value)),
                ],
                &[],
            ),
        );
        let settings =
            Settings::load(&RootFs::new(tree.root()).unwrap(), Some("/fixture/user")).unwrap();
        let device = |path: &str| Device {
            path: path.to_owned(),
            kind: DeviceKind::Touchscreen,
            schema: format!("{schema}:{path}"),
            keys: Vec::new(),
        };
        let one = device(first);
        let two = device(second);
        let setting = |origin, locked| Setting {
            name: "output",
            set: true,
            resolved: Resolved {
                origin,
                locked,
                value: value.clone(),
                ignored: Vec::new(),
            },
        };
        let user = Origin::User {
            path: user_path.to_owned(),
        };
        let writable = setting(user.clone(), false);
        let locked = setting(user, true);
        let other = setting(
            Origin::Database {
                path: "/db/system".to_owned(),
                locked: false,
            },
            false,
        );
        for mixed in [&locked, &other] {
            assert_eq!(
                touchscreen_repair(&settings, &[(&one, &writable), (&two, mixed)]),
                Repair::None
            );
        }
        let Repair::Command(command) =
            touchscreen_repair(&settings, &[(&one, &writable), (&two, &writable)])
        else {
            panic!("both paths are writable");
        };
        assert_eq!(
            command.command,
            format!(
                "gsettings reset {schema}:{first} output && gsettings reset {schema}:{second} output"
            )
        );
        let undo = command.undo.unwrap();
        assert_eq!(undo.matches("gsettings set").count(), 2);
        assert!(undo.contains(first) && undo.contains(second));
    }
}
