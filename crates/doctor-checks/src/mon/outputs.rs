//! Colour, rotation and primary findings based on output configuration.

use std::collections::BTreeSet;

use doctor_core::installed::InstalledSet;
use doctor_core::kanshi::{Kanshi, Reading, Setting};
use doctor_core::resources::Resources;
use doctor_core::session::settings::Layers;
use doctor_core::session::{Inputs, join};
use doctor_core::wm::Config;
use doctor_core::wm::lines::{split_args, strip_quotes};
use doctor_core::wm::xwayland::{Mode, Xwayland};
use doctor_core::{
    Area, CheckError, CheckId, Context, Evidence, FileKind, Finding, FsError, Session, Severity,
};

use crate::desktop::{at, expand_home};
use crate::display::{
    self, InstalledKanshi,
    layouts::{Parameter, monitor_parameters},
    monitors,
};
use crate::power::units;
use crate::wm::lid::built_in_panel;

use super::{DISPLAYD, Monitor, SWAY, cached};

const DRM: &str = "/sys/class/drm";
const SENSOR: &str = "iio-sensor-proxy";
const SENSOR_UNIT: &str = "/etc/systemd/system/iio-sensor-proxy.service";

pub(super) struct SwayOutput {
    path: String,
    line: u32,
    name: String,
    parameters: Vec<Parameter>,
}

impl SwayOutput {
    fn evidence(&self, note: impl Into<String>) -> Evidence {
        at(&self.path, Some(self.line), note)
    }
}

fn sway_outputs(config: &Config) -> Vec<SwayOutput> {
    let mut outputs = Vec::new();
    let mut block: Option<String> = None;
    let mut seen = BTreeSet::new();
    for statement in &config.statements {
        let words: Vec<String> = split_args(&statement.text)
            .into_iter()
            .map(|word| strip_quotes(&word).to_owned())
            .collect();
        let (name, rest) = if statement.in_block {
            let Some(name) = block.as_deref() else {
                continue;
            };
            (name, words.as_slice())
        } else {
            block = None;
            if statement.keyword != "output" {
                continue;
            }
            let Some(name) = words.get(1) else {
                continue;
            };
            if statement.opens {
                block = Some(name.clone());
            }
            (name.as_str(), &words[2..])
        };
        let origin = config.origin(statement.file, statement.line);
        if seen.insert((origin.path.clone(), origin.line, name.to_owned())) {
            outputs.push(SwayOutput {
                path: origin.path,
                line: origin.line,
                name: name.to_owned(),
                parameters: monitor_parameters(rest),
            });
        }
    }
    outputs
}

impl Monitor {
    fn outputs(&self, cx: &Context) -> &[SwayOutput] {
        self.sway_outputs
            .get_or_init(|| sway_outputs(self.config(cx, Session::Sway)))
    }

    fn kanshi(&self, cx: &Context) -> Result<Option<&Kanshi>, CheckError> {
        Ok(cached(&self.kanshi, || {
            let Some(home) = self.home.as_deref() else {
                return Ok(None);
            };
            let file = join(home, display::CONFIG);
            if cx.fs.kind(&file)? == FileKind::Missing {
                return Ok(None);
            }
            let inputs = self.inputs(cx)?;
            let package =
                InstalledKanshi::in_set(inputs.system, &InstalledSet::new(&inputs.packages));
            let (version, shown) = package.reading();
            let generated = if inputs.is_installed("regolith-displayd") {
                let resources =
                    Resources::load_layers(&cx.fs, &Layers::for_context(cx, Session::Sway))?;
                let (folder, _) =
                    display::kanshi_folders(home, &resources, |path| expand_home(Some(home), path));
                display::generated_kanshi_config(&cx.fs, &file, &folder)
            } else {
                None
            };
            let reading = Reading {
                version,
                shown,
                generated,
            };
            Ok(Kanshi::read(&cx.fs, &file, Some(home), &reading)?)
        })?
        .as_ref())
    }

    fn monitors(&self, cx: &Context) -> Result<&monitors::UserMonitors, CheckError> {
        cached(&self.monitors, || {
            if self.home.is_none() {
                return Ok(monitors::UserMonitors::default());
            }
            Ok(monitors::user_monitors(
                self.inputs(cx)?,
                self.session_model(cx, Session::I3)?,
            )?)
        })
    }
}

fn finding(number: u16, severity: Severity, message: &str, evidence: Evidence) -> Finding {
    Finding::new(CheckId::new(Area::Mon, number), severity, message)
        .with_sessions(SWAY)
        .with_evidence(evidence)
}

pub(super) fn manual_profiles(cx: &Context, model: &Monitor) -> Result<Vec<Finding>, CheckError> {
    if model.session(Session::Sway).is_none()
        || !model.displayd(cx)?[0]
        || model.displayd_blocker(cx)?.is_some()
        || !model.sway_color(cx)?
    {
        return Ok(Vec::new());
    }
    Ok(model.outputs(cx).iter().filter(|output| output.parameters.contains(&Parameter::ColorProfile))
        .map(|output| finding(2, Severity::Warning,
            "Regolith-displayd replaces this sway colour profile at session start, on each sway reload and when the output returns. It applies the colord default or sRGB. Assign an imported profile in Settings › Color.",
            output.evidence(format!("replaced: colour profile for {}", output.name)),
        )).collect())
}

fn drm_panel(entry: &str) -> bool {
    entry
        .strip_prefix("card")
        .and_then(|rest| rest.split_once('-'))
        .is_some_and(|(card, connector)| {
            !card.is_empty()
                && card.bytes().all(|b| b.is_ascii_digit())
                && built_in_panel(connector)
        })
}

fn panel(cx: &Context, model: &Monitor) -> Result<Option<Evidence>, CheckError> {
    if let Some(entry) = cx.fs.read_dir(DRM)?.iter().find(|e| drm_panel(e)) {
        return Ok(Some(
            Evidence::file(join(DRM, entry)).with_note("built-in panel"),
        ));
    }
    if let Some(output) = model
        .outputs(cx)
        .iter()
        .find(|output| built_in_panel(&output.name))
    {
        return Ok(Some(
            output.evidence(format!("built-in panel {}", output.name)),
        ));
    }
    if let Some(output) = model
        .kanshi(cx)?
        .iter()
        .flat_map(|k| &k.profiles)
        .flat_map(|profile| &profile.outputs)
        .find(|output| built_in_panel(&output.criterion))
    {
        return Ok(Some(at(
            &output.path,
            Some(output.line),
            format!("built-in panel {}", output.criterion),
        )));
    }
    Ok(model.monitors(cx)?.panels.first().cloned())
}

fn displayd_blocker(
    cx: &Context,
    model: &Monitor,
    marked: bool,
    missing: &str,
) -> Result<Option<Evidence>, CheckError> {
    if marked {
        model.displayd_blocker(cx)
    } else {
        Ok(Some(Evidence::file(DISPLAYD).with_note(missing)))
    }
}

/// Whether the sensor proxy is installed and its system unit is not masked.
pub(crate) fn sensor_available(inputs: &Inputs) -> Result<bool, FsError> {
    Ok(inputs.is_installed(SENSOR) && !units::links_to_null(&inputs.fs, SENSOR_UNIT)?)
}

pub(super) fn rotation(cx: &Context, model: &Monitor) -> Result<Vec<Finding>, CheckError> {
    if model.session(Session::Sway).is_none() {
        return Ok(Vec::new());
    }
    if !sensor_available(model.inputs(cx)?)?
        || model.setting(
            cx,
            Session::Sway,
            "org.gnome.settings-daemon.peripherals.touchscreen",
            "orientation-lock",
        )? == Some(true)
    {
        return Ok(Vec::new());
    }
    let Some(panel) = panel(cx, model)? else {
        return Ok(Vec::new());
    };
    if let Some(reason) = displayd_blocker(
        cx,
        model,
        model.displayd(cx)?[1],
        "the accelerometer marker is missing",
    )? {
        let note = reason.note.as_deref().unwrap_or_default();
        let detail = format!("not-in-sway: {note}");
        return Ok(vec![finding(4, Severity::Info,
            "The built-in panel can rotate in X11, but sway has no running regolith-displayd with automatic rotation support.",
            reason.with_note(detail),
        ).with_evidence(panel)]);
    }
    let transforms = model
        .outputs(cx)
        .iter()
        .filter(|output| {
            built_in_panel(&output.name) && output.parameters.contains(&Parameter::Transform)
        })
        .map(|output| output.evidence(format!("transform-replaced: transform for {}", output.name)))
        .chain(
            model
                .kanshi(cx)?
                .into_iter()
                .flat_map(|k| &k.profiles)
                .flat_map(|profile| &profile.outputs)
                .filter(|output| {
                    built_in_panel(&output.criterion)
                        && output.settings.contains(&Setting::Transform)
                })
                .map(|output| {
                    at(
                        &output.path,
                        Some(output.line),
                        format!("transform-replaced: transform for {}", output.criterion),
                    )
                }),
        );
    let mut seen = BTreeSet::new();
    Ok(transforms.filter(|evidence| seen.insert((evidence.path.clone(), evidence.line)))
        .map(|evidence| finding(4, Severity::Warning,
            "Regolith-displayd overrides this built-in panel's transform whenever the sensor reports a turn while orientation lock is off.",
            evidence,
        )).collect())
}

/// A displayd comment contains a quoted name, with escapes in newer files.
fn primary_name(line: &str) -> Option<String> {
    let rest = line
        .trim_start()
        .strip_prefix("# regolith-displayd: primary")?;
    if !rest.starts_with(char::is_whitespace) {
        return None;
    }
    let quoted = rest.trim();
    let raw = quoted.strip_prefix('"')?.strip_suffix('"')?;
    Some(escaped_name(quoted).unwrap_or_else(|| raw.to_owned()))
}

fn escaped_name(quoted: &str) -> Option<String> {
    let mut chars = quoted.strip_prefix('"')?.chars();
    let mut name = String::new();
    while let Some(ch) = chars.next() {
        match ch {
            '"' => return chars.as_str().trim().is_empty().then_some(name),
            '\\' if chars.as_str().starts_with(['\\', '"']) => {
                name.push(chars.next()?);
            }
            '\\' if chars.as_str().starts_with("u{") => {
                let (code, rest) = chars.as_str()[2..].split_once('}')?;
                if !code.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                    return None;
                }
                name.push(char::from_u32(u32::from_str_radix(code, 16).ok()?)?);
                chars = rest.chars();
            }
            '\\' => return None,
            _ => name.push(ch),
        }
    }
    None
}

fn primary_comment(cx: &Context, model: &Monitor) -> Result<Option<Evidence>, CheckError> {
    let Some(kanshi) = model.kanshi(cx)? else {
        return Ok(None);
    };
    let multi_output: BTreeSet<_> = kanshi
        .profiles
        .iter()
        .filter(|profile| {
            profile
                .outputs
                .iter()
                .filter(|output| !output.flexible)
                .count()
                >= 2
        })
        .map(|profile| &profile.path)
        .collect();
    for path in kanshi
        .files
        .iter()
        .filter(|path| multi_output.contains(path))
    {
        let Some(bytes) = cx.fs.read(path)? else {
            continue;
        };
        for (index, line) in String::from_utf8_lossy(&bytes).lines().enumerate() {
            if let Some(name) = primary_name(line) {
                return Ok(Some(at(
                    path,
                    Some(index as u32 + 1),
                    format!("no-x-primary: saved primary {name}"),
                )));
            }
        }
    }
    Ok(None)
}

pub(super) fn primary(cx: &Context, model: &Monitor) -> Result<Vec<Finding>, CheckError> {
    if model.session(Session::Sway).is_none()
        || Xwayland::read(model.config(cx, Session::Sway)).mode == Mode::Disabled
    {
        return Ok(Vec::new());
    }
    let saved = match primary_comment(cx, model)? {
        Some(comment) => Some(comment),
        None => model
            .monitors(cx)?
            .primary
            .clone()
            .map(|evidence| evidence.with_note("no-x-primary: saved primary in monitors.xml")),
    };
    let Some(saved) = saved else {
        return Ok(Vec::new());
    };
    Ok(displayd_blocker(cx, model, model.displayd(cx)?[2], "the Xwayland primary marker is missing")?
        .into_iter().map(|reason| finding(5, Severity::Info,
            "X programs under Xwayland see no primary display even though one was chosen in Settings.", saved.clone())
            .with_evidence(reason)).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn primary_comments_decode_modern_and_legacy_output_names() {
        assert_eq!(
            primary_name(r#"  # regolith-displayd: primary "Proofing screen""#).as_deref(),
            Some("Proofing screen")
        );
        assert_eq!(
            primary_name(r#"# regolith-displayd: primary "Desk \"left\" \\ bay\u{9}""#).as_deref(),
            Some("Desk \"left\" \\ bay\t")
        );
        assert_eq!(
            primary_name(r#"# regolith-displayd: primary "Desk "left" \ bay""#).as_deref(),
            Some("Desk \"left\" \\ bay")
        );
        assert_eq!(primary_name(r#"# regolith-displayd: primary "DP-19"#), None);
        assert_eq!(primary_name("# regolith-displayd: primary DP-19"), None);
    }

    #[test]
    fn drm_panels_require_a_numbered_card_and_internal_connector() {
        for name in ["eDP-19", "LVDS-21", "DSI-23", "eDP-19-2"] {
            assert!(built_in_panel(name));
            assert!(drm_panel(&format!("card17-{name}")));
        }
        for name in [
            "card-eDP-19",
            "cardN-eDP-19",
            "card17-DP-19",
            "card17-edp-19",
            "eDP-19",
        ] {
            assert!(!drm_panel(name));
        }
        assert!(!built_in_panel("*"));
    }
}
