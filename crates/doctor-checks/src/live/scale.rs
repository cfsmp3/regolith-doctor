//! DISP-005: the X11 bar's scale was settled by whichever monitor was
//! measured at login.
//!
//! With no `Xft.dpi` of the user's own, the i3 session's bar takes its
//! scale once, at login: from the `Xft.dpi` GNOME Flashback publishes for
//! the automatic UI scale of the primary monitor, or, when nothing
//! publishes one, from the X screen's own DPI. Monitors that need other
//! scales get a bar of the wrong size.

use doctor_core::fix::Proposal;
use doctor_core::gvariant::Value;
use doctor_core::probe::view::{self, Monitor, Screen};
use doctor_core::probe::{X11_RESOURCES, X11_SCREEN};
use doctor_core::xres::session::{self, HomeFiles};
use doctor_core::{CheckError, Evidence, Session, Severity};

use super::{BarScale, Live, probe};
use crate::settings::{INTERFACE, World, note, origin_evidence};

/// The DPI of one unit of scale.
const DPI_PER_SCALE: i64 = 96;
/// The DPI from which i3 doubles its logical pixels (DPI / 96 ≥ 1.25).
const SCALING_DPI: i64 = 120;
/// Below this height GNOME Flashback never picks scale 2.
const HIDPI_MIN_HEIGHT: i64 = 1200;
/// The narrowest 4K width; narrower HDMI monitors keep scale 1.
const SMALLEST_4K_WIDTH: i64 = 3656;
/// The DPI above which (in both directions) GNOME Flashback picks scale 2.
const HIDPI_LIMIT: f64 = 192.0;
/// Physical sizes that are really an aspect ratio.
const ASPECT_AS_SIZE: [(i64, i64); 6] = [
    (1600, 900),
    (1600, 1000),
    (160, 90),
    (160, 100),
    (16, 9),
    (16, 10),
];
/// The key GNOME Flashback's automatic scale gives way to.
const SCALING_FACTOR: &str = "scaling-factor";

/// GNOME Flashback 3.58's automatic scale of a monitor (`calculate_scale`
/// in `backends/gf-monitor.c`), its arithmetic included.
fn automatic_scale(monitor: &Monitor) -> i64 {
    if monitor.height < HIDPI_MIN_HEIGHT {
        return 1;
    }
    let hdmi = monitor
        .name
        .get(..4)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("HDMI"));
    if hdmi && monitor.width < SMALLEST_4K_WIDTH {
        return 1;
    }
    if ASPECT_AS_SIZE.contains(&(monitor.width_mm, monitor.height_mm)) {
        return 1;
    }
    if monitor.width_mm > 0 && monitor.height_mm > 0 {
        let dpi_x = monitor.width as f64 / (monitor.width_mm as f64 / 25.4);
        let dpi_y = monitor.height as f64 / (monitor.height_mm as f64 / 25.4);
        if dpi_x > HIDPI_LIMIT && dpi_y > HIDPI_LIMIT {
            return 2;
        }
    }
    1
}

/// i3's DPI for a height in pixels and millimetres: `height * 25.4 /
/// height_mm`, truncated, as `libi3` computes it without `Xft.dpi`.
fn dpi(height: i64, height_mm: i64) -> i64 {
    (height as f64 * 25.4 / height_mm as f64) as i64
}

/// Whether i3 scales at a DPI.
fn scales(dpi: i64) -> bool {
    dpi >= SCALING_DPI
}

/// The class of a DPI for messages.
fn class(dpi: i64) -> &'static str {
    if scales(dpi) {
        "scales"
    } else {
        "does not scale"
    }
}

/// A monitor's name, marked when it is primary.
fn named(monitor: &Monitor) -> String {
    if monitor.primary {
        format!("{} (primary)", monitor.name)
    } else {
        monitor.name.clone()
    }
}

/// The screen and its monitors for the evidence.
fn screen_note(screen: &Screen, monitors: &[&Monitor]) -> String {
    let monitors: Vec<String> = monitors
        .iter()
        .map(|m| {
            format!(
                "{} {}x{}{:+}{:+} {}x{} mm",
                named(m),
                m.width,
                m.height,
                m.x,
                m.y,
                m.width_mm,
                m.height_mm
            )
        })
        .collect();
    format!(
        "screen {}x{} ({}x{} mm); monitors: {}",
        screen.width,
        screen.height,
        screen.width_mm,
        screen.height_mm,
        monitors.join(", ")
    )
}

pub(crate) fn bar_scale(live: &Live<'_>) -> Result<Vec<Proposal>, CheckError> {
    let Some(screen) = view::screen(live.probes) else {
        return Ok(Vec::new());
    };
    let monitors: Vec<&Monitor> = screen
        .monitors
        .iter()
        .flatten()
        .filter(|m| m.width_mm > 0 && m.height_mm > 0)
        .collect();
    if monitors.len() < 2 {
        return Ok(Vec::new());
    }
    let Some(database) = view::resources(live.probes, live.session) else {
        return Ok(Vec::new());
    };
    // A user who pinned Xft.dpi in their files chose the scale.
    let home = live
        .cx
        .home
        .as_ref()
        .and_then(|h| h.to_str())
        .map(HomeFiles::new);
    if session::resolve(&live.cx.fs, home.as_ref(), Session::I3)
        .lookup(b"Xft.dpi")
        .is_some()
    {
        return Ok(Vec::new());
    }
    let screen_evidence = probe(X11_SCREEN, screen_note(&screen, &monitors));
    let finding = match database.get("Xft.dpi") {
        Some(loaded) => {
            let Some(origin) = scaling_factor_is_zero(live)? else {
                return Ok(Vec::new());
            };
            let scales: Vec<i64> = monitors.iter().map(|m| automatic_scale(m)).collect();
            if scales.iter().all(|s| *s == scales[0]) {
                return Ok(Vec::new());
            }
            let each: Vec<String> = monitors
                .iter()
                .zip(&scales)
                .map(|(m, s)| format!("{} scale {s}", named(m)))
                .collect();
            let mut distinct = scales.clone();
            distinct.sort_unstable();
            distinct.dedup();
            let values: Vec<String> = distinct
                .iter()
                .map(|s| format!("{} for scale {s}", s * DPI_PER_SCALE))
                .collect();
            // The primary monitor is marked in the list; say so when it is
            // not in it.
            let primary = if monitors.iter().any(|m| m.primary) {
                String::new()
            } else {
                match screen.monitors.iter().flatten().find(|m| m.primary) {
                    Some(m) => format!("; {} is primary now", m.name),
                    None => "; no monitor is primary now".to_owned(),
                }
            };
            let message = format!(
                "the bar's scale comes from Xft.dpi {loaded}, which the session published at login for one monitor, but the monitors need different scales ({}{primary}); pin Xft.dpi in ~/.config/regolith3/Xresources: {}",
                each.join(", "),
                values.join(", ")
            );
            live.finding(BarScale::ID, Severity::Warning, message)
                .with_evidence(screen_evidence)
                .with_evidence(probe(X11_RESOURCES, format!("Xft.dpi: {loaded}")))
                .with_evidence(origin)
        }
        None => {
            if screen.height_mm <= 0 {
                return Ok(Vec::new());
            }
            let screen_dpi = dpi(screen.height, screen.height_mm);
            let dpis: Vec<i64> = monitors
                .iter()
                .map(|m| dpi(m.height, m.height_mm))
                .collect();
            if dpis.iter().all(|d| scales(*d) == scales(screen_dpi)) {
                return Ok(Vec::new());
            }
            let each: Vec<String> = monitors
                .iter()
                .zip(&dpis)
                .map(|(m, d)| format!("{} {d} DPI ({})", named(m), class(*d)))
                .collect();
            let message = format!(
                "nothing publishes Xft.dpi, so the bar follows the X screen's {screen_dpi} DPI ({}), fixed when the X server started, but the monitors differ: {}",
                class(screen_dpi),
                each.join(", ")
            );
            live.finding(BarScale::ID, Severity::Warning, message)
                .with_evidence(screen_evidence)
                .with_evidence(probe(X11_RESOURCES, "no Xft.dpi"))
        }
    };
    Ok(vec![Proposal::manual(finding.with_fix(
        BarScale::FIX_CLASS,
        format!(
            "Pin Xft.dpi in ~/.config/regolith3/Xresources ({DPI_PER_SCALE} per unit of scale) so the bar's scale no longer depends on the monitors at login. Report-only: nothing is changed."
        ),
    ))])
}

/// Whether the effective `scaling-factor` of the i3 session is 0: the
/// evidence of where it comes from when it is, `None` when it is not or
/// the schema is not installed.
fn scaling_factor_is_zero(live: &Live<'_>) -> Result<Option<Evidence>, CheckError> {
    let world = World::load(live.cx)?;
    let Some((schema, key)) = world.key(INTERFACE, SCALING_FACTOR) else {
        return Ok(None);
    };
    let Some(i3) = world.sessions.iter().find(|s| s.session == Session::I3) else {
        return Ok(None);
    };
    let resolved = world.resolve(schema, key, i3);
    if resolved.value != Value::Uint32(0) {
        return Ok(None);
    }
    Ok(Some(origin_evidence(
        &resolved.origin,
        note(INTERFACE, SCALING_FACTOR, &resolved.value),
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn monitor(name: &str, size: (i64, i64), mm: (i64, i64)) -> Monitor {
        Monitor {
            name: name.to_owned(),
            width: size.0,
            height: size.1,
            width_mm: mm.0,
            height_mm: mm.1,
            ..Monitor::default()
        }
    }

    #[test]
    fn flashback_scales_by_height_connector_aspect_and_dpi() {
        let cases = [
            // A 4K laptop panel and a 1080p monitor.
            ("eDP-1", (3840, 2160), (344, 194), 2),
            ("DP-1", (1920, 1080), (527, 296), 1),
            // Below 1200 pixels high, whatever the density.
            ("eDP-1", (2560, 1199), (100, 50), 1),
            ("eDP-1", (2880, 1200), (250, 150), 2),
            // A television on HDMI narrower than 4K, in any letter case.
            ("HDMI-A-0", (3200, 1800), (300, 170), 1),
            ("hdmi-2", (3200, 1800), (300, 170), 1),
            ("HDMI-A-0", (3840, 2160), (300, 170), 2),
            ("DP-2", (3200, 1800), (300, 170), 2),
            // An aspect ratio given as the size.
            ("eDP-1", (2560, 1440), (160, 90), 1),
            ("eDP-1", (2560, 1600), (16, 10), 1),
            ("eDP-1", (2560, 1440), (161, 90), 2),
            // Exactly 192 is not above it.
            ("eDP-1", (3840, 2160), (508, 200), 1),
            ("eDP-1", (3840, 2160), (507, 200), 2),
            // Both directions must exceed it.
            ("eDP-1", (3840, 2160), (300, 400), 1),
        ];
        for (name, size, mm, scale) in cases {
            assert_eq!(
                automatic_scale(&monitor(name, size, mm)),
                scale,
                "{name} {size:?} {mm:?}"
            );
        }
    }

    #[test]
    fn i3_truncates_its_dpi_and_scales_from_120() {
        assert_eq!(dpi(2160, 571), 96);
        assert_eq!(dpi(2160, 194), 282);
        // 645 * 25.4 / 129 is 127 exactly, but 126.99… in floating point.
        assert_eq!(dpi(645, 129), 126);
        assert!(!scales(119));
        assert!(scales(120));
        assert_eq!(class(dpi(1080, 228)), "scales");
        assert_eq!(class(dpi(1080, 229)), "does not scale");
    }
}
