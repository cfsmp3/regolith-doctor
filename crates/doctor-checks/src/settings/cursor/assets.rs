//! The cursor names and nominal sizes the active theme can supply.

use std::io::BufReader;

use doctor_core::fix::Proposal;
use doctor_core::gsettings::{Resolved, SessionInfo};
use doctor_core::kanshi::Kanshi;
use doctor_core::session::env::{Scope, Value as EnvValue};
use doctor_core::session::{SessionModel, join};
use doctor_core::xres::session::HomeFiles;
use doctor_core::{CheckError, Evidence, FileKind, RootFs, Session, Severity};

use crate::desktop::Desktop;
use crate::display::{InstalledKanshi, layouts};
use crate::input::gate;
use crate::power::units::{self, Unit};
use crate::session as session_checks;

use super::super::look::{Kind, Themes};
use super::super::{CursorCoverage, World};
use super::resources;
use super::search::{self, Search};
use super::{SIZE, THEME, cursor_evidence, report, resolved, scale, size};

const ARROW: &[&str] = &["default", "left_ptr"];
const CORE: &[(&str, &[&str])] = &[
    ("arrow", ARROW),
    ("hand", &["pointer", "hand2", "hand1"]),
    ("text", &["text", "xterm"]),
    ("wait", &["wait", "watch"]),
    ("progress", &["progress", "left_ptr_watch"]),
    ("crosshair", &["crosshair", "cross"]),
    ("help", &["help", "question_arrow"]),
    ("not-allowed", &["not-allowed", "crossed_circle"]),
    ("move", &["move", "fleur", "grabbing"]),
];
const HORIZONTAL: &[&str] = &["ew-resize", "sb_h_double_arrow"];
const VERTICAL: &[&str] = &["ns-resize", "sb_v_double_arrow"];

fn missing(search: &Search<'_>, chain: &[String], arrow: Option<&str>) -> Vec<String> {
    let mut missing = Vec::new();
    for (entry, alternatives) in CORE {
        let served = if *entry == "arrow" {
            arrow.is_some()
        } else {
            search.find(chain, alternatives).is_some()
        };
        if !served {
            missing.push(format!("{entry} ({})", alternatives.join(" or ")));
        }
    }
    if search.find(chain, HORIZONTAL).is_none() || search.find(chain, VERTICAL).is_none() {
        missing.push(format!(
            "resize ({} and {})",
            HORIZONTAL.join(" or "),
            VERTICAL.join(" or ")
        ));
    }
    missing
}

fn home_default(
    fs: &RootFs,
    home: Option<&str>,
    themes: &Themes<'_>,
    gnome: &Resolved,
) -> Result<Option<Proposal>, CheckError> {
    let Some(path) = search::home_dirs(home)
        .into_iter()
        .map(|dir| join(&dir, "default/index.theme"))
        .find(|path| fs.kind(path).is_ok_and(|kind| kind == FileKind::File))
    else {
        return Ok(None);
    };
    let Some(index) = fs.read_to_string(&path).ok().flatten() else {
        return Ok(None);
    };
    let Some((line, written, inherited)) = search::inheritance(&index) else {
        return Ok(None);
    };
    let Some(name) = inherited.first() else {
        return Ok(None);
    };
    let installed = themes.installed(Kind::Cursor, name)?;
    if installed && gnome.value.as_str() == Some(name) {
        return Ok(None);
    }
    let effect = if installed {
        "points away from GNOME's theme"
    } else {
        "points to an uninstalled theme"
    };
    Ok(Some(report(
        CursorCoverage::ID,
        Severity::Info,
        &[Session::I3],
        format!(
            "The home default cursor {effect}. An X11 cursor loader using default, including i3's root and frame cursors, can show a different cursor."
        ),
        "default-differs",
        [Evidence::file(path).at_line(line).with_note(written)],
        vec![cursor_evidence(THEME, gnome)],
    )))
}

fn x11_size(
    world: &World<'_>,
    session: &SessionInfo,
    gnome: i32,
    resources: &resources::Definitions,
) -> f64 {
    if let Some(size) = resources
        .size
        .as_ref()
        .and_then(resources::text)
        .and_then(|value| value.parse::<u32>().ok())
        .filter(|value| *value != 0)
    {
        return f64::from(size);
    }
    f64::from(gnome) * f64::from(scale(world, session).max(1))
}

fn kanshi_option(words: &[String]) -> Option<&str> {
    let mut args = words.iter().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--" {
            break;
        }
        if let Some(path) = arg.strip_prefix("-c") {
            return if path.is_empty() {
                args.next().map(String::as_str)
            } else {
                Some(path)
            };
        }
    }
    None
}

fn kanshi_path(
    desktop: &Desktop<'_>,
    model: &SessionModel,
    inputs: &doctor_core::session::Inputs,
) -> Result<Option<String>, CheckError> {
    let home = desktop.home();
    let fs = &desktop.cx.fs;
    if let Unit::Real { text, .. } = units::find(fs, home, "regolith-init-kanshi.service")? {
        if let Some(exec) = units::exec_start(&text) {
            if let Some(path) = kanshi_option(&exec.words) {
                return Ok(if path.contains("%h") {
                    home.map(|home| path.replace("%h", home))
                } else {
                    Some(desktop.expand_home(path))
                });
            }
        }
    }
    Ok(model
        .config_home(inputs)
        .map(|dir| join(&dir, "kanshi/config")))
}

fn sway_sizes(
    desktop: &Desktop<'_>,
    model: &SessionModel,
    inputs: &doctor_core::session::Inputs,
    gnome: i32,
) -> Result<Vec<f64>, CheckError> {
    let config = desktop.wm_config(Session::Sway);
    let mut scales: Vec<_> = layouts::sway_scales(&config).collect();
    let fs = &desktop.cx.fs;
    if let Some(path) = kanshi_path(desktop, model, inputs)? {
        let (version, _) = InstalledKanshi::of(desktop)?.reading();
        if let Some(config) = Kanshi::load_as(fs, &path, desktop.home(), version)? {
            scales.extend(
                config
                    .profiles
                    .into_iter()
                    .flat_map(|profile| profile.scales),
            );
        }
    }
    let mut sizes = Vec::new();
    for scale in
        std::iter::once(1.0).chain(scales.iter().filter_map(|scale| scale.parse::<f64>().ok()))
    {
        let requested = f64::from(gnome) * scale;
        if requested.is_finite() && requested > 0.0 && !sizes.contains(&requested) {
            sizes.push(requested);
        }
    }
    Ok(sizes)
}

fn sizes(
    fs: &RootFs,
    out: &mut Vec<Proposal>,
    session: Session,
    path: &str,
    requested: Vec<f64>,
    gnome: &Resolved,
) {
    let Ok(Some(file)) = fs.open(path) else {
        return;
    };
    let Ok(sizes) = search::nominal_sizes(BufReader::new(file)) else {
        return;
    };
    for request in requested {
        let Some(nearest) = search::unavailable(&sizes, request) else {
            continue;
        };
        let fact = format!("Requested size {request}, closest nominal size {nearest}");
        out.push(report(
            CursorCoverage::ID,
            Severity::Info,
            &[session],
            format!(
                "{fact}. The cursor loader's pick differs by {}.",
                (f64::from(nearest) - request).abs()
            ),
            "size-unavailable",
            [Evidence::file(path).with_note(fact)],
            vec![cursor_evidence(SIZE, gnome)],
        ));
    }
}

fn search_path(model: &SessionModel) -> Option<Option<&str>> {
    match model
        .env
        .scope(Scope::Session)
        .get("XCURSOR_PATH")
        .map(|var| &var.value)
    {
        Some(EnvValue::Unknown) => None,
        Some(EnvValue::Set(path)) => Some(Some(path)),
        None => Some(None),
    }
}

pub(in super::super) fn evaluate(world: &mut World<'_>) -> Result<Vec<Proposal>, CheckError> {
    if world.installed().next().is_none() {
        return Ok(Vec::new());
    }
    let fs = &world.cx.fs;
    let home = world.home.as_deref();
    let themes = Themes::new(fs, home);
    let sessions = session_checks::World::read(world.cx)?;
    let mut out = Vec::new();
    for session in world.installed() {
        let tag = session.session;
        let Some(gnome_theme) = resolved(world, session, THEME) else {
            continue;
        };
        let Some(gnome_name) = gnome_theme.value.as_str() else {
            continue;
        };
        if tag == Session::I3 {
            out.extend(home_default(fs, home, &themes, &gnome_theme)?);
        }
        let Some(model) = sessions
            .models
            .iter()
            .find(|model| model.spec.session == tag)
        else {
            continue;
        };
        let Some(replacement) = search_path(model) else {
            continue;
        };
        let search = Search::new(fs, search::directories(home, replacement));
        if !search.has_cursors() {
            continue;
        }
        let mut desktop = Desktop::load(world.cx)?;
        let definitions = if tag == Session::I3 && resources::waits(fs) {
            resources::x11(fs, home.map(HomeFiles::new).as_ref(), true)
        } else {
            resources::Definitions::default()
        };
        let name = match tag {
            Session::I3 => definitions
                .theme
                .as_ref()
                .and_then(resources::text)
                .unwrap_or(gnome_name),
            Session::Sway if gate::mirrors_cursor(&desktop)? => gnome_name,
            Session::Sway => {
                let Some(seat) = desktop
                    .wm(tag)?
                    .seat_cursors
                    .iter()
                    .rfind(|seat| seat.place.user)
                else {
                    continue;
                };
                seat.theme.as_str()
            }
            Session::Gnome => continue,
        };
        if !themes.installed(Kind::Cursor, name)? {
            continue;
        }
        let Some((path, line)) = search.theme_source(name) else {
            continue;
        };
        let chain = search.chain(name, tag == Session::I3);
        let arrow = search.find(&chain, ARROW);
        let missing = missing(&search, &chain, arrow.as_deref());
        if !missing.is_empty() {
            let fact = format!("Cursor theme {name} cannot serve {}", missing.join("; "));
            let mut source = Evidence::file(path).with_note(&fact);
            if let Some(line) = line {
                source = source.at_line(line);
            }
            out.push(report(
                CursorCoverage::ID,
                Severity::Warning,
                &[tag],
                fact,
                "missing-names",
                [source],
                vec![cursor_evidence(THEME, &gnome_theme)],
            ));
        }
        let Some(arrow) = arrow else { continue };
        let Some(gnome_size) = resolved(world, session, SIZE) else {
            continue;
        };
        let Some(gnome) = size(&gnome_size.value) else {
            continue;
        };
        let requested = if tag == Session::I3 {
            vec![x11_size(world, session, gnome, &definitions)]
        } else {
            sway_sizes(&desktop, model, &sessions.inputs, gnome)?
        };
        sizes(fs, &mut out, tag, &arrow, requested, &gnome_size);
    }
    Ok(out)
}
