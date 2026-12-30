//! DISP-021 to DISP-024: display scaling chosen for one Regolith session
//! that reaches the other one, judged from files alone. All four are
//! report-only.
//!
//! They share one scaling model, built from the models the doctor already
//! has:
//!
//! - the pinned `Xft.dpi` ([`pinned_dpi`]): the home resource layers an
//!   X11 login consults (`~/.Xdefaults`, `~/.Xresources`, each
//!   administrator `<XDG_CONFIG_DIRS entry>/regolith3/Xresources` weakest
//!   first, `~/.config/regolith3/Xresources`), each preprocessed on its
//!   own, the last plain-number `Xft.dpi` line winning;
//! - the recorded text factor and DISP-002's tolerance
//!   ([`crate::settings::disp`]), and the effective `text-scaling-factor`
//!   and `scaling-factor` of the GSettings model;
//! - XWL-004's resource loader predicate
//!   ([`crate::session::xwayland::resource_loader`]);
//! - each sway output's scale and where it comes from ([`scale_sources`]):
//!   user `output … scale` lines ([`super::layouts::sway_lines`]), then the
//!   outputs of the kanshi configuration and what it includes, then
//!   regolith-displayd's saved profiles in `profiles/` of the kanshi
//!   folder; a kanshi profile output that sets an output's scale wins over
//!   a sway line for that output (DISP-010's rule);
//! - GNOME Flashback's saved monitor scales ([`super::monitors::saved_scales`]);
//! - the session environment (LNCH-001's and SES-002's model) for the
//!   toolkit variables both sessions read;
//! - XWL-002's test for the X11 programs sway starts
//!   ([`crate::session::xwayland::x11_starts`]).
//!
//! - DISP-021 (warning, sway, `i3-dpi`): a text factor the X11 login
//!   derived from a still-pinned `Xft.dpi` and that sway's native
//!   applications multiply with every output's scale.
//! - DISP-022 (warning, sway, `doubled`): with the XWayland loader active,
//!   a pinned `Xft.dpi` above 96 while a sway output has a scale above 1:
//!   X11 text grows from the DPI and again from sway's upscale.
//! - DISP-023 (warning, both, `both-sessions` / `output-names`): toolkit
//!   scale variables from a layer both sessions read.
//! - DISP-024 (both; `one-session` warning, `x11-blurry` info, sway
//!   only): a display scale only one session applies; X11 programs sway
//!   starts while its outputs carry fractional or differing scales.

use doctor_core::fix::Proposal;
use doctor_core::gsettings::{Origin, Resolved};
use doctor_core::gvariant::Value;
use doctor_core::kanshi::{Kanshi, Reading};
use doctor_core::session::env::Layer as EnvLayer;
use doctor_core::session::join;
use doctor_core::session::settings::{Layer, Layers};
use doctor_core::xres::cpp::{self, Layout, Options};
use doctor_core::xres::db::{self, Grammar};
use doctor_core::xres::session::HomeFiles;
use doctor_core::{CheckError, Evidence, FileKind, FixClass, Session, Severity};

use super::layouts::{Parameter, sets, sway_lines};
use super::monitors::saved_scales;
use super::{
    BOTH, SWAY, ScalingDoubled, ScalingOneSession, ScalingTextFactor, ScalingToolkit, Setup,
};
use crate::desktop::{Desktop, at, finding};
use crate::settings::{INTERFACE, World as SettingsWorld, note, origin_evidence};

/// The advice of every finding: the checks change nothing.
const ADVICE: &str = "Nothing to change automatically: choose where each session takes its scale from, and keep one session's choice out of the other.";

/// The DPI the X11 session treats as no scaling.
const BASE_DPI: f64 = 96.0;

/// The winning `Xft.dpi` line of the home resource layers.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Pin {
    /// The file the line was read from (an included file for a line pulled
    /// in through `#include`).
    pub path: String,
    /// Its line.
    pub line: u32,
    /// The value as written.
    pub text: String,
    /// The value.
    pub value: f64,
}

/// Whether a resource value is a plain number: digits with at most one
/// dot, never a leading dot.
fn plain_number(text: &str) -> Option<f64> {
    let mut dots = 0;
    let ok = text.starts_with(|c: char| c.is_ascii_digit())
        && text.chars().all(|c| {
            if c == '.' {
                dots += 1;
                true
            } else {
                c.is_ascii_digit()
            }
        })
        && dots <= 1;
    ok.then(|| text.parse::<f64>().ok())
        .flatten()
        .filter(|v| v.is_finite())
}

/// The pinned `Xft.dpi`: the home resource layers an X11 login consults,
/// weakest first, each preprocessed on its own (the two home files with
/// the home on their include path), the last plain-number `Xft.dpi` line
/// winning. System resource files and the look never count.
pub(crate) fn pinned_dpi(desktop: &Desktop<'_>) -> Result<Option<Pin>, CheckError> {
    let Some(home_dir) = desktop.home() else {
        return Ok(None);
    };
    let fs = &desktop.cx.fs;
    let home = HomeFiles::new(home_dir);
    let layers = Layers::for_context(desktop.cx, Session::Sway);
    let home_options = Options {
        layout: Layout::Logical,
        include_dirs: vec![home_dir.to_owned()],
        defines: Vec::new(),
        stdin: false,
    };
    let regolith_options = crate::session::xwayland::resource_options(&layers);
    let mut files: Vec<(String, &Options)> = vec![
        (join(home_dir, ".Xdefaults"), &home_options),
        (home.xresources(), &home_options),
    ];
    for (dir, layer) in layers.priority().rev() {
        if matches!(layer, Layer::User) {
            continue;
        }
        files.push((join(dir, "Xresources"), &regolith_options));
    }
    files.push((home.user_file(), &regolith_options));
    let mut seen: Vec<String> = Vec::new();
    let mut pin = None;
    for (path, options) in files {
        if seen.contains(&path) {
            continue;
        }
        seen.push(path.clone());
        if fs.kind(&path)? != FileKind::File {
            continue;
        }
        let Some(output) = cpp::preprocess(fs, &path, options) else {
            continue;
        };
        for def in db::parse(&output, Grammar::Xrdb).definitions {
            if def.name != b"Xft.dpi" {
                continue;
            }
            let text = String::from_utf8_lossy(&def.value).trim().to_owned();
            if let Some(value) = plain_number(&text) {
                pin = Some(Pin {
                    path: def.path.clone(),
                    line: def.line,
                    text,
                    value,
                });
            }
        }
    }
    Ok(pin)
}

/// Where a sway output's scale comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SourceKind {
    /// A user `output … scale` line.
    Sway,
    /// An output of the kanshi configuration or a file it includes.
    Kanshi,
    /// An output of a profile regolith-displayd saved.
    Saved,
}

/// A sway output's scale with its source.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ScaleSource {
    /// The output, as the source names it.
    pub name: String,
    /// The scale as written.
    pub text: String,
    /// The scale.
    pub value: f64,
    /// The file.
    pub path: String,
    /// The line.
    pub line: u32,
    /// The kind of source.
    pub kind: SourceKind,
}

impl ScaleSource {
    fn evidence(&self, note: &str) -> Evidence {
        at(&self.path, Some(self.line), note)
    }

    /// What the source is, for messages.
    fn described(&self) -> String {
        let what = match self.kind {
            SourceKind::Sway => "sway output line",
            SourceKind::Kanshi => "kanshi profile output",
            SourceKind::Saved => "saved regolith-displayd profile output",
        };
        format!("{what} at {}:{}", self.path, self.line)
    }
}

/// A scale value: a positive finite number.
fn scale_value(text: &str) -> Option<f64> {
    text.trim()
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite() && *v > 0.0)
}

/// The kanshi profile outputs that set a scale, in reading order.
fn kanshi_scales(kanshi: &Kanshi, kind: SourceKind, out: &mut Vec<ScaleSource>) {
    for profile in &kanshi.profiles {
        for output in &profile.outputs {
            if output.criterion == "*" || output.criterion.starts_with('$') {
                continue;
            }
            if !sets(output).contains(&Parameter::Scale) {
                continue;
            }
            let Some(text) = output.scale.as_deref() else {
                continue;
            };
            let Some(value) = scale_value(text) else {
                continue;
            };
            if out
                .iter()
                .any(|s| s.path == output.path && s.line == output.line)
            {
                continue;
            }
            out.push(ScaleSource {
                name: output.criterion.clone(),
                text: text.to_owned(),
                value,
                path: output.path.clone(),
                line: output.line,
                kind,
            });
        }
    }
}

/// Every sway output scale and its source, in reading order: user sway
/// lines (shipped partials, `*`, split parts and values that are no
/// positive finite number left out; `exec swaymsg` lines are no output
/// lines), then the kanshi configuration with its includes, then the
/// saved profiles in `profiles/` of the kanshi folder that the
/// configuration does not read. A sway line for an output a kanshi
/// profile output scales is left out: kanshi's value wins.
pub(crate) fn scale_sources(desktop: &Desktop<'_>) -> Result<Vec<ScaleSource>, CheckError> {
    if !desktop.installed(Session::Sway) {
        return Ok(Vec::new());
    }
    let fs = &desktop.cx.fs;
    let config = desktop.wm_config(Session::Sway);
    let parts = super::split::own_area_names(fs, desktop.home(), &config, Session::Sway)?;
    let mut lines = Vec::new();
    for line in sway_lines(&config) {
        if line.name == "*" || parts.iter().any(|p| p.eq_ignore_ascii_case(&line.name)) {
            continue;
        }
        let Some(text) = line.scales.last() else {
            continue;
        };
        let Some(value) = scale_value(text) else {
            continue;
        };
        lines.push(ScaleSource {
            name: line.name.clone(),
            text: text.clone(),
            value,
            path: line.path.clone(),
            line: line.line,
            kind: SourceKind::Sway,
        });
    }
    let mut profiles = Vec::new();
    if let Some(setup) = Setup::of(desktop)? {
        let mut read: Vec<String> = Vec::new();
        if let Some(kanshi) = setup.read_installed(fs)?.filter(|k| !k.refused()) {
            kanshi_scales(&kanshi, SourceKind::Kanshi, &mut profiles);
            read.extend(kanshi.files.iter().cloned());
        }
        let folder = format!("{}/profiles", setup.folder);
        let (version, shown) = setup.installed.reading();
        for name in fs.read_dir(&folder)? {
            let path = format!("{folder}/{name}");
            if read.contains(&path) || fs.kind(&path)? != FileKind::File {
                continue;
            }
            let reading = Reading {
                version,
                shown: shown.clone(),
                generated: None,
            };
            if let Some(saved) =
                Kanshi::read(fs, &path, Some(&setup.home), &reading)?.filter(|k| !k.refused())
            {
                kanshi_scales(&saved, SourceKind::Saved, &mut profiles);
            }
        }
    }
    lines.retain(|line| !profiles.iter().any(|p| p.name == line.name));
    lines.extend(profiles);
    Ok(lines)
}

fn report(
    id: doctor_core::CheckId,
    severity: Severity,
    sessions: &[Session],
    message: String,
    evidence: Vec<Evidence>,
) -> Proposal {
    Proposal::manual(finding(
        id,
        severity,
        FixClass::ReportOnly,
        sessions,
        message,
        evidence,
        ADVICE,
    ))
}

/// A number as the doctor prints factors: without a trailing `.0`.
fn number(value: f64) -> String {
    format!("{value}")
}

/// DISP-021: a text factor tuned for i3 enlarges sway too.
pub(super) fn text_factor(desktop: &mut Desktop<'_>) -> Result<Vec<Proposal>, CheckError> {
    let Some(sway) = desktop
        .session(Session::Sway)
        .filter(|s| s.installed)
        .cloned()
    else {
        return Ok(Vec::new());
    };
    let Some(home) = desktop.home().map(str::to_owned) else {
        return Ok(Vec::new());
    };
    let pin = pinned_dpi(desktop)?;
    let cx = desktop.cx;
    let world = SettingsWorld::of_desktop(desktop)?;
    let Some(user_db) = world.user_db().map(str::to_owned) else {
        return Ok(Vec::new());
    };
    let Some((schema, key)) = world.key(INTERFACE, "text-scaling-factor") else {
        return Ok(Vec::new());
    };
    let resolved = world.resolve(schema, key, &sway);
    let Some(factor) = resolved.value.as_f64() else {
        return Ok(Vec::new());
    };
    if !SettingsWorld::from_user(&resolved) || factor <= 1.0 {
        return Ok(Vec::new());
    }
    let (record_path, recorded) = crate::settings::disp::recorded_factor(cx, &home)?;
    let Some(recorded) = recorded else {
        return Ok(Vec::new());
    };
    if crate::settings::disp::disagrees(factor, recorded) {
        return Ok(Vec::new());
    }
    let Some(pin) = pin else {
        return Ok(Vec::new());
    };
    let mut message = format!(
        "text-scaling-factor is {} in the user's settings, the factor the X11 session derived from the Xft.dpi of {} pinned for it; sway's native applications multiply it with every output's own scale",
        number(factor),
        pin.text
    );
    if crate::a11y::text_follower(cx)? {
        message.push_str(", and sway scales its window titles and bar by it as well");
    }
    message.push_str(" (i3-dpi)");
    Ok(vec![report(
        ScalingTextFactor::ID,
        Severity::Warning,
        SWAY,
        message,
        vec![
            Evidence::file(&user_db).with_note("i3-dpi"),
            at(&pin.path, Some(pin.line), format!("Xft.dpi: {}", pin.text)),
            Evidence::file(&record_path).with_note(number(recorded)),
        ],
    )])
}

/// Whether XWL-004's resource loader would run in sway.
fn loader_runs(desktop: &Desktop<'_>) -> Result<bool, CheckError> {
    let Some(home) = desktop.home().map(HomeFiles::new) else {
        return Ok(false);
    };
    let world = crate::session::World::read(desktop.cx)?;
    let layers = Layers::for_home(&desktop.cx.fs, Some(&home), Session::Sway);
    crate::session::xwayland::resource_loader(&world, Some(&home), &layers)
}

/// DISP-022: X11 applications in sway inherit a DPI pinned for i3.
pub(super) fn doubled(desktop: &mut Desktop<'_>) -> Result<Vec<Proposal>, CheckError> {
    if !desktop.installed(Session::Sway) {
        return Ok(Vec::new());
    }
    let Some(pin) = pinned_dpi(desktop)?.filter(|pin| pin.value > BASE_DPI) else {
        return Ok(Vec::new());
    };
    let scaled: Vec<ScaleSource> = scale_sources(desktop)?
        .into_iter()
        .filter(|s| s.value > 1.0)
        .collect();
    if scaled.is_empty() || !loader_runs(desktop)? {
        return Ok(Vec::new());
    }
    Ok(scaled
        .iter()
        .map(|source| {
            report(
                ScalingDoubled::ID,
                Severity::Warning,
                SWAY,
                format!(
                    "X11 applications in sway get the Xft.dpi of {} pinned for the X11 session, as the session's resource loader merges it into XWayland's resources, and sway then upscales their windows on output {} by its scale of {} ({}): X11 text grows twice (doubled)",
                    pin.text,
                    source.name,
                    source.text,
                    source.described()
                ),
                vec![
                    at(&pin.path, Some(pin.line), "doubled"),
                    source.evidence(&format!("output {} scale {}", source.name, source.text)),
                ],
            )
        })
        .collect())
}

/// The toolkit scale variables DISP-023 judges, in report order.
const TOOLKIT: [&str; 8] = [
    "GDK_SCALE",
    "GDK_DPI_SCALE",
    "QT_SCALE_FACTOR",
    "QT_SCREEN_SCALE_FACTORS",
    "QT_FONT_DPI",
    "ELM_SCALE",
    "_JAVA_OPTIONS",
    "JDK_JAVA_OPTIONS",
];

/// A positive finite factor.
fn factor(text: &str) -> Option<f64> {
    scale_value(text.trim().trim_matches(['"', '\'']))
}

/// The Java UI scale an options value sets: the last
/// `-Dsun.java2d.uiScale=` option, as a factor (`2`, `2x`, `200%`,
/// `192dpi`).
fn java_scale(options: &str) -> Option<f64> {
    let value = options
        .split_whitespace()
        .filter_map(|word| word.strip_prefix("-Dsun.java2d.uiScale="))
        .next_back()?;
    if let Some(percent) = value.strip_suffix('%') {
        return factor(percent).map(|v| v / 100.0);
    }
    if let Some(dpi) = value.strip_suffix("dpi") {
        return factor(dpi).map(|v| v / BASE_DPI);
    }
    factor(value.strip_suffix('x').unwrap_or(value))
}

/// What a `QT_SCREEN_SCALE_FACTORS` value enlarges: `None` when nothing;
/// otherwise whether an enlarging entry names an output only one
/// session's naming scheme produces.
fn screen_factors(value: &str) -> Option<bool> {
    let value = value.trim();
    if !value.contains('=') {
        return factor(value).filter(|v| *v > 1.0).map(|_| false);
    }
    let mut enlarging = Vec::new();
    for entry in value.split(';') {
        let Some((name, number)) = entry.split_once('=') else {
            continue;
        };
        if factor(number).is_some_and(|v| v > 1.0) {
            enlarging.push(name.trim());
        }
    }
    if enlarging.is_empty() {
        return None;
    }
    Some(enlarging.iter().any(|name| {
        let (sway, x11) = crate::wm::outputs::produced_by(name);
        sway != x11
    }))
}

/// The kind of a toolkit variable's value, with what it does in sway;
/// `None` when it enlarges nothing.
fn toolkit_effect(name: &str, value: &str) -> Option<(&'static str, &'static str)> {
    let above = |limit: f64| factor(value).is_some_and(|v| v > limit);
    let both = "both-sessions";
    match name {
        "GDK_SCALE" if above(1.0) => Some((
            both,
            "under Wayland neither GTK 3 nor GTK 4 honours it, but a GTK application running through XWayland multiplies its window by it and sway's upscale grows the window further",
        )),
        "GDK_DPI_SCALE" if above(1.0) => Some((
            both,
            "GTK 3 scales its text by it on both backends, on top of the output's scale; GTK 4 disregards it",
        )),
        "QT_SCALE_FACTOR" if above(1.0) => Some((
            both,
            "Qt 5 and Qt 6 scale their whole interface by it, on top of the output's scale",
        )),
        "QT_FONT_DPI" if above(BASE_DPI) => Some((
            both,
            "Qt 5 grows its text by the value over 96 and Qt 6 its whole interface, on top of the output's scale",
        )),
        "ELM_SCALE" if above(1.0) => Some((
            both,
            "EFL multiplies its whole interface by it, on top of the output's scale",
        )),
        "_JAVA_OPTIONS" | "JDK_JAVA_OPTIONS" if java_scale(value).is_some_and(|v| v > 1.0) => {
            Some((
                both,
                "Java runs only through XWayland in sway, so its windows are multiplied first and upscaled by the output's scale afterwards",
            ))
        }
        "QT_SCREEN_SCALE_FACTORS" => match screen_factors(value)? {
            true => Some((
                "output-names",
                "an enlarging entry names an output only one session's naming scheme produces, so that factor misses in the other session, while the session it matches scales the whole interface under Qt 6 and the device pixel ratio under Qt 5, on top of the output's scale",
            )),
            false => Some((
                both,
                "a matched factor scales the whole interface under Qt 6 and the device pixel ratio under Qt 5, on top of the output's scale; under sway, XWayland applications see the sway output names too",
            )),
        },
        _ => None,
    }
}

/// DISP-023: toolkit scale variables shared by both sessions.
pub(super) fn toolkit(desktop: &mut Desktop<'_>) -> Result<Vec<Proposal>, CheckError> {
    if !desktop.installed(Session::I3) || !desktop.installed(Session::Sway) {
        return Ok(Vec::new());
    }
    let world = crate::session::World::read(desktop.cx)?;
    let model = |session: Session| world.models.iter().find(|m| m.spec.session == session);
    let (Some(i3), Some(sway)) = (model(Session::I3), model(Session::Sway)) else {
        return Ok(Vec::new());
    };
    let scope = |model: &doctor_core::session::SessionModel| {
        if model.builtin.is_some() {
            model.env.window_manager.clone()
        } else {
            model.env.session.clone()
        }
    };
    let (i3_vars, sway_vars) = (scope(i3), scope(sway));
    let mut out = Vec::new();
    for name in TOOLKIT {
        let (Some(a), Some(b)) = (i3_vars.get(name), sway_vars.get(name)) else {
            continue;
        };
        let (Some(value), Some(other)) = (a.value.text(), b.value.text()) else {
            continue;
        };
        let (Some(origin), Some(theirs)) = (a.last(), b.last()) else {
            continue;
        };
        if value != other
            || origin != theirs
            || matches!(origin.layer, EnvLayer::EnvFile | EnvLayer::SessionScript)
        {
            continue;
        }
        let Some(path) = origin.path.as_deref() else {
            continue;
        };
        let Some((kind, effect)) = toolkit_effect(name, value) else {
            continue;
        };
        out.push(report(
            ScalingToolkit::ID,
            Severity::Warning,
            BOTH,
            format!(
                "{name}={value} is set in a layer both sessions read (i3 and sway); in sway, {effect} ({kind})"
            ),
            vec![at(path, origin.line, kind)],
        ));
    }
    Ok(out)
}

/// A `scaling-factor` value as a number.
fn uint(value: &Value) -> Option<f64> {
    match value {
        Value::Uint32(n) => Some(f64::from(*n)),
        other => other.as_f64(),
    }
}

/// The i3 session's resolved `scaling-factor`, with the evidence for it
/// when a layer above the schema's default sets it.
fn x11_factor(world: &SettingsWorld<'_>) -> Option<(f64, Option<Evidence>, Resolved)> {
    let i3 = world
        .sessions
        .iter()
        .find(|s| s.session == Session::I3 && s.installed)?;
    let (schema, key) = world.key(INTERFACE, "scaling-factor")?;
    let resolved = world.resolve(schema, key, i3);
    let value = uint(&resolved.value)?;
    let evidence = (!matches!(resolved.origin, Origin::Default { .. })).then(|| {
        origin_evidence(
            &resolved.origin,
            note(INTERFACE, "scaling-factor", &resolved.value),
        )
    });
    Some((value, evidence, resolved))
}

/// DISP-024: a display scale only one session applies, and X11 programs
/// sway starts on outputs with fractional or differing scales.
pub(super) fn one_session(desktop: &mut Desktop<'_>) -> Result<Vec<Proposal>, CheckError> {
    if !desktop.installed(Session::Sway) {
        return Ok(Vec::new());
    }
    let both = desktop.installed(Session::I3);
    let sources = scale_sources(desktop)?;
    let mut out = Vec::new();
    if both {
        let pin = pinned_dpi(desktop)?;
        let monitors = saved_scales(desktop)?;
        let world = SettingsWorld::of_desktop(desktop)?;
        let (global, factor_evidence) = match x11_factor(&world) {
            Some((value, evidence, _)) => (value, evidence),
            None => (0.0, None),
        };
        let pinned = pin.as_ref().is_some_and(|pin| pin.value > BASE_DPI);
        let monitor_files: Vec<Evidence> = monitors
            .files
            .iter()
            .map(|path| {
                Evidence::file(path).with_note("the X11 session's saved monitor configuration")
            })
            .collect();
        // Sway to X11.
        for source in sources.iter().filter(|s| s.value > 1.0) {
            let covered_by_monitor = monitors
                .scales
                .iter()
                .any(|m| m.connector == source.name && m.scale > 1.0);
            if global > 1.0 || covered_by_monitor || pinned {
                continue;
            }
            let mut evidence = vec![source.evidence("one-session")];
            evidence.extend(factor_evidence.clone());
            evidence.extend(monitor_files.iter().cloned());
            out.push(report(
                ScalingOneSession::ID,
                Severity::Warning,
                BOTH,
                format!(
                    "output {} has scale {} in sway ({}), but the X11 session gives it no scale: scaling-factor is {}, no monitors.xml scales it above 1 and no Xft.dpi above 96 is pinned, so it reaches one session only (one-session)",
                    source.name,
                    source.text,
                    source.described(),
                    number(global)
                ),
                evidence,
            ));
        }
        // X11 to sway.
        let sway_scaled = |name: &str| sources.iter().any(|s| s.value > 1.0 && s.name == name);
        if global >= 2.0 && !sources.iter().any(|s| s.value > 1.0) {
            if let Some(evidence) = factor_evidence.clone() {
                out.push(report(
                    ScalingOneSession::ID,
                    Severity::Warning,
                    BOTH,
                    format!(
                        "the X11 session's scaling-factor is {}, but no sway source scales any output above 1, so the scale reaches the X11 session only (one-session)",
                        number(global)
                    ),
                    vec![evidence.with_note("one-session")],
                ));
            }
        }
        let mut seen: Vec<(String, u32, String)> = Vec::new();
        for monitor in monitors.scales.iter().filter(|m| m.scale >= 2.0) {
            let key = (
                monitor.path.clone(),
                monitor.line,
                monitor.connector.clone(),
            );
            if sway_scaled(&monitor.connector) || seen.contains(&key) {
                continue;
            }
            seen.push(key);
            out.push(report(
                ScalingOneSession::ID,
                Severity::Warning,
                BOTH,
                format!(
                    "{} gives connector {} a scale of {} in the X11 session, but no sway source scales {} above 1, so the scale reaches the X11 session only (one-session)",
                    monitor.path, monitor.connector, monitor.scale, monitor.connector
                ),
                vec![at(&monitor.path, Some(monitor.line), "one-session")],
            ));
        }
    }
    out.extend(blurry(desktop, &sources)?);
    Ok(out)
}

/// DISP-024 `x11-blurry`.
fn blurry(desktop: &Desktop<'_>, sources: &[ScaleSource]) -> Result<Vec<Proposal>, CheckError> {
    // One scale per output, the first source of each in reading order.
    let mut outputs: Vec<&ScaleSource> = Vec::new();
    for source in sources {
        if !outputs.iter().any(|o| o.name == source.name) {
            outputs.push(source);
        }
    }
    let fractional = |s: &ScaleSource| s.value.fract() != 0.0;
    let differing = outputs
        .iter()
        .any(|a| outputs.iter().any(|b| (a.value - b.value).abs() > 1e-9));
    let affected: Vec<&&ScaleSource> = outputs
        .iter()
        .filter(|s| fractional(s) || (differing && s.value > 1.0))
        .collect();
    if affected.is_empty() {
        return Ok(Vec::new());
    }
    let world = crate::session::World::read(desktop.cx)?;
    let starts = crate::session::xwayland::x11_starts(&world)?;
    let Some(first) = starts.first() else {
        return Ok(Vec::new());
    };
    let programs: Vec<&str> = {
        let mut names: Vec<&str> = Vec::new();
        for start in &starts {
            if !names.contains(&start.program.as_str()) {
                names.push(&start.program);
            }
        }
        names
    };
    let place = first.line.map_or_else(
        || first.path.clone(),
        |line| format!("{}:{line}", first.path),
    );
    Ok(affected
        .iter()
        .map(|source| {
            let why = if fractional(source) {
                "a fractional scale".to_owned()
            } else {
                "a scale other outputs do not share".to_owned()
            };
            let mut evidence = vec![source.evidence("x11-blurry")];
            evidence.extend(
                starts
                    .iter()
                    .map(|start| at(&start.path, start.line, format!("starts {}", start.program))),
            );
            report(
                ScalingOneSession::ID,
                Severity::Info,
                SWAY,
                format!(
                    "sway starts {} ({place}), which runs through XWayland, while output {} has scale {} ({}), {why}: sway draws X11 windows at scale 1 and upscales them, so an X11 window stays sharp on one output at best (x11-blurry)",
                    programs.join(", "),
                    source.name,
                    source.text,
                    source.described()
                ),
                evidence,
            )
        })
        .collect())
}

#[cfg(test)]
mod tests;
