//! COMP-002 (a second compositor from autostart) and COMP-003 (compositor
//! configuration where the compositor's init does not read it).

use doctor_core::fix::{Edit, FileEdit, Proposal, Repair};
use doctor_core::session::autostart::Item;
use doctor_core::{CheckError, Evidence, FileKind, Finding, FixClass, Session, Severity};

use super::{CompositorConfig, Grouped, SecondCompositor, World, at, finding, the_sessions};

/// Programs that are compositors.
pub(super) const COMPOSITORS: [&str; 4] = ["picom", "compiz", "compton", "xcompmgr"];

/// Whether Regolith's compositor is installed: a `regolith-compositor-*`
/// package other than `regolith-compositor-none`.
fn regolith_compositor(world: &World) -> bool {
    world
        .inputs
        .installed
        .keys()
        .any(|p| p.starts_with("regolith-compositor-") && p != "regolith-compositor-none")
}

/// The base name of a started entry's program.
pub(super) fn started_program(item: &Item) -> Option<String> {
    if !item.started() {
        return None;
    }
    let program = item.winner.as_ref()?.program()?;
    Some(program.rsplit('/').next().unwrap_or_default().to_owned())
}

/// The fix that hides an autostart entry for the user: a file of the same
/// id in `~/.config/autostart` with `Hidden=true`. `None` (manual) without
/// a home, or when the user already has an autostart file of that id (one
/// that does not count, or the winner itself). Anything else at that path
/// makes applying the creation refuse.
pub(super) fn hide(world: &World, item: &Item) -> Result<Option<(FileEdit, String)>, CheckError> {
    let Some(entry) = &item.winner else {
        return Ok(None);
    };
    let Some(path) = world
        .inputs
        .in_home(&format!(".config/autostart/{}", item.id))
    else {
        return Ok(None);
    };
    if entry.path == path || item.shadowed.contains(&path) {
        return Ok(None);
    }
    let raw = |key: &str| {
        entry
            .keys
            .get(key)
            .map(|e| e.value.clone())
            .unwrap_or_default()
    };
    let bytes = format!(
        "[Desktop Entry]\nType=Application\nName={}\nExec={}\nHidden=true\n",
        raw("Name"),
        raw("Exec")
    );
    Ok(Some((
        FileEdit {
            path: path.clone(),
            edit: Edit::Create {
                bytes: bytes.into_bytes(),
            },
        },
        path,
    )))
}

/// COMP-002.
pub(super) fn second(world: &World) -> Result<Vec<Finding>, CheckError> {
    Ok(second_fixes(world)?
        .into_iter()
        .map(|p| p.finding)
        .collect())
}

/// COMP-002 with its fixes.
pub(super) fn second_fixes(world: &World) -> Result<Vec<Proposal>, CheckError> {
    let regolith = regolith_compositor(world);
    let mut grouped: Grouped<String, (Item, String)> = Grouped::new();
    for (session, items) in world.autostart()? {
        if session == Session::I3 && !regolith {
            continue;
        }
        for item in items {
            let Some(program) = started_program(&item) else {
                continue;
            };
            if COMPOSITORS.contains(&program.as_str()) {
                grouped.add(item.id.clone(), session, (item, program));
            }
        }
    }
    let mut out = Vec::new();
    for (id, sessions, (item, program)) in grouped.into_iter() {
        let path = item
            .winner
            .as_ref()
            .map(|e| e.path.clone())
            .unwrap_or_default();
        let message = format!(
            "The autostart entry {path} starts {program} in {}, next to the compositor Regolith runs itself",
            the_sessions(&sessions)
        );
        let (repair, class, summary) = match hide(world, &item)? {
            Some((edit, target)) => (
                Repair::Edits(vec![edit]),
                SecondCompositor::FIX_CLASS,
                format!("Create {target} with Hidden=true, which hides {id} for you."),
            ),
            None => (
                Repair::None,
                FixClass::Guided,
                format!(
                    "Hide {id} for the user: put Hidden=true in a working ~/.config/autostart/{id}."
                ),
            ),
        };
        out.push(Proposal {
            finding: finding(
                SecondCompositor::ID,
                Severity::Warning,
                &sessions,
                message,
                vec![Evidence::file(&path)],
                class,
                summary,
            ),
            repair,
        });
    }
    Ok(out)
}

/// Where a compositor configuration is not read by Regolith's init.
const IGNORED: [&str; 4] = [
    ".config/picom/picom.conf",
    ".config/picom.conf",
    ".config/regolith/picom/config",
    ".config/regolith2/picom/config",
];

/// The resource the init reads the configuration's path from.
const RESOURCE: &str = "regolith.compositor.picom.config";

/// COMP-003.
pub(super) fn config(world: &World) -> Result<Vec<Finding>, CheckError> {
    let fs = &world.inputs.fs;
    if !world.models.iter().any(|m| m.spec.session == Session::I3) {
        return Ok(Vec::new());
    }
    if fs.kind("/usr/share/regolith-compositor/init")? != FileKind::File {
        return Ok(Vec::new());
    }
    let Some(own) = world.inputs.in_home(".config/regolith3/picom/config") else {
        return Ok(Vec::new());
    };
    let used = if fs.kind(&own)? == FileKind::File {
        own.clone()
    } else {
        "/etc/regolith/picom/config".to_owned()
    };
    let mut out = Vec::new();
    for rel in IGNORED {
        let Some(path) = world.inputs.in_home(rel) else {
            continue;
        };
        if fs.kind(&path)? != FileKind::File {
            continue;
        }
        out.push(finding(
            CompositorConfig::ID,
            Severity::Info,
            &[Session::I3],
            format!("{path} is not read: Regolith's compositor uses {used}"),
            vec![Evidence::file(&path)],
            CompositorConfig::FIX_CLASS,
            format!("Move the settings you want into {own}."),
        ));
    }
    if let Some(xresources) = world.inputs.in_home(".config/regolith3/Xresources") {
        let text = fs.read_to_string(&xresources)?.unwrap_or_default();
        for (i, line) in text.lines().enumerate() {
            let Some((name, value)) = line.split_once(':') else {
                continue;
            };
            if name.trim() != RESOURCE {
                continue;
            }
            out.push(finding(
                CompositorConfig::ID,
                Severity::Info,
                &[Session::I3],
                format!(
                    "{xresources} sets {RESOURCE} to {}; the compositor reads it only while {own} does not exist",
                    value.trim()
                ),
                vec![at(&xresources, Some(i as u32 + 1))],
                CompositorConfig::FIX_CLASS,
                format!("Put the configuration in {own} instead."),
            ));
        }
    }
    Ok(out)
}
