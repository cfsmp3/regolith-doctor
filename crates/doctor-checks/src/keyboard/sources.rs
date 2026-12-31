//! KBD-003: keyboard layouts claimed by places that fight each other.
//!
//! - warning (sway): with the GNOME list in force, a user
//!   `input type:keyboard` or `input *` line setting `xkb_layout` or
//!   `xkb_variant`, which regolith-inputd overwrites at every start and
//!   reload;
//! - warning (sway): with the GNOME list in force, `XKB_DEFAULT_LAYOUT`
//!   assigned;
//! - warning (i3): gnome-flashback's `input-sources` enabled while a user
//!   file runs `setxkbmap`: a top-level line (one that starts in the
//!   first column) of an X11 login script of the root's start-up family
//!   (`~/.xprofile` and `~/.xsessionrc` on the Xsession family, none on
//!   the Xinit family: [`X11Startup::login_scripts`]), or an `exec` or
//!   `exec_always` line of a user partial;
//! - info (sway): an `input` line for one device identifier setting
//!   `xkb_layout`, which applies to that keyboard alone;
//! - warning (both sessions installed): the sessions settle on different
//!   first layouts.
//!
//! When the conflicting settings of a session want exactly one layout list,
//! the fix is the `gsettings` command storing it in the GNOME list.

use doctor_core::fix::{Command, Proposal, Reason, Repair};
use doctor_core::gsettings::{Resolved, Settings};
use doctor_core::gvariant::{Type, Value};
use doctor_core::resources;
use doctor_core::session::X11Startup;
use doctor_core::{CheckError, Evidence, FixClass, Session, Severity};

use super::{
    INPUT_SOURCES, LayoutConflicts, flashback_input_sources, gnome_in_force, gnome_sources,
    resolve, sway_own,
};
use crate::desktop::{Desktop, at, finding};
use crate::settings::{fix_summary, restore_command, set_command};
use crate::wm_view::split_words;

pub(crate) fn first_column(line: &str) -> Option<&str> {
    let line = line.trim_end_matches('\r');
    (!line.starts_with([' ', '\t', '#'])).then_some(line)
}

/// A setting that fights the GNOME list, and the layouts it wants.
struct Conflict {
    evidence: Evidence,
    message: String,
    /// The layouts and variants it wants, when it says.
    wants: Option<(Vec<String>, Vec<String>)>,
}

pub(super) fn evaluate(desktop: &mut Desktop<'_>) -> Result<Vec<Proposal>, CheckError> {
    let mut out = Vec::new();
    if desktop.installed(Session::Sway) {
        let conflicts = sway_conflicts(desktop)?;
        propose(desktop, Session::Sway, conflicts, &mut out)?;
        device_layouts(desktop, &mut out)?;
    }
    if desktop.installed(Session::I3) {
        let conflicts = i3_conflicts(desktop)?;
        propose(desktop, Session::I3, conflicts, &mut out)?;
    }
    if desktop.installed(Session::I3) && desktop.installed(Session::Sway) {
        differing_sessions(desktop, &mut out)?;
    }
    Ok(out)
}

/// Comma-separated layouts and variants as lists of one length.
fn lists(layout: &str, variant: &str) -> (Vec<String>, Vec<String>) {
    let layouts: Vec<String> = layout.split(',').map(str::to_owned).collect();
    let mut variants: Vec<String> = variant.split(',').map(str::to_owned).collect();
    variants.resize(layouts.len(), String::new());
    (layouts, variants)
}

fn sway_conflicts(desktop: &mut Desktop<'_>) -> Result<Vec<Conflict>, CheckError> {
    let mut conflicts = Vec::new();
    if desktop.home().is_none() || !gnome_in_force(desktop, Session::Sway)? {
        return Ok(conflicts);
    }
    let config = desktop.wm(Session::Sway)?;
    let own = sway_own(config, "xkb_layout").map(|layout| {
        let variant = sway_own(config, "xkb_variant").map_or("", |v| v.value.as_str());
        lists(&layout.value, variant)
    });
    for input in config.inputs.iter().filter(|i| {
        i.place.user
            && (i.identifier == "type:keyboard" || i.identifier == "*")
            && (i.key == "xkb_layout" || i.key == "xkb_variant")
    }) {
        conflicts.push(Conflict {
            evidence: at(
                &input.place.path,
                Some(input.place.line),
                format!("input {} {} {}", input.identifier, input.key, input.value),
            ),
            message: format!(
                "input {} sets {} {}, which regolith-inputd replaces with the GNOME input sources at every start and reload",
                input.identifier, input.key, input.value
            ),
            wants: own.clone(),
        });
    }
    let mut env = resources::xkb_environment(&desktop.cx.fs, desktop.home())?;
    if let Some(layout) = env.remove("XKB_DEFAULT_LAYOUT") {
        let variant = env
            .remove("XKB_DEFAULT_VARIANT")
            .map(|v| v.value)
            .unwrap_or_default();
        conflicts.push(Conflict {
            evidence: at(&layout.path, Some(layout.line), format!("XKB_DEFAULT_LAYOUT={}", layout.value)),
            message: format!(
                "XKB_DEFAULT_LAYOUT={} asks for another layout source, while regolith-inputd applies the GNOME input sources",
                layout.value
            ),
            wants: Some(lists(&layout.value, &variant)),
        });
    }
    Ok(conflicts)
}

fn i3_conflicts(desktop: &mut Desktop<'_>) -> Result<Vec<Conflict>, CheckError> {
    let mut conflicts = Vec::new();
    let Some(home) = desktop.home().map(str::to_owned) else {
        return Ok(conflicts);
    };
    if !flashback_input_sources(desktop)? {
        return Ok(conflicts);
    }
    let message = |command: &str| {
        format!(
            "`{command}` sets the layout behind gnome-flashback, which manages the X11 layouts from the GNOME input sources"
        )
    };
    for name in X11Startup::login_scripts_of(&desktop.cx.fs)? {
        let path = format!("{home}/{name}");
        let Some(bytes) = desktop.cx.fs.read(&path)? else {
            continue;
        };
        for (index, line) in String::from_utf8_lossy(&bytes).split('\n').enumerate() {
            let Some(line) = first_column(line) else {
                continue;
            };
            if let Some(wants) = setxkbmap(line) {
                conflicts.push(Conflict {
                    evidence: at(&path, Some(index as u32 + 1), line),
                    message: message(line),
                    wants,
                });
            }
        }
    }
    let config = desktop.wm(Session::I3)?;
    for exec in config.execs.iter().filter(|e| e.place.user) {
        if let Some(wants) = setxkbmap(&exec.command) {
            conflicts.push(Conflict {
                evidence: at(
                    &exec.place.path,
                    Some(exec.place.line),
                    format!("exec {}", exec.command),
                ),
                message: message(&exec.command),
                wants,
            });
        }
    }
    Ok(conflicts)
}

/// For a `setxkbmap` command line, the layouts and variants it asks for
/// (`None` when it names no layout); `None` overall for any other line.
fn setxkbmap(line: &str) -> Option<Option<(Vec<String>, Vec<String>)>> {
    let words = split_words(line);
    let (program, args) = words.split_first()?;
    if program != "setxkbmap" && !program.ends_with("/setxkbmap") {
        return None;
    }
    let (mut layout, mut variant) = (None, None);
    let mut positional = Vec::new();
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-layout" => layout = args.next().cloned(),
            "-variant" => variant = args.next().cloned(),
            "-model" | "-option" | "-rules" | "-keycodes" | "-symbols" | "-types" | "-compat"
            | "-geometry" | "-keymap" | "-display" | "-device" | "-I" | "-config" => {
                args.next();
            }
            other if other.starts_with('-') => {}
            other => positional.push(other.to_owned()),
        }
    }
    let mut positional = positional.into_iter();
    let layout = layout.or_else(|| positional.next());
    let variant = variant.or_else(|| positional.next()).unwrap_or_default();
    Some(layout.map(|l| lists(&l, &variant)))
}

/// The GNOME list value for layouts and variants.
fn sources_value(layouts: &[String], variants: &[String]) -> Value {
    let items = layouts
        .iter()
        .zip(variants)
        .map(|(layout, variant)| {
            let id = if variant.is_empty() {
                layout.clone()
            } else {
                format!("{layout}+{variant}")
            };
            Value::Tuple(vec![Value::String("xkb".to_owned()), Value::String(id)])
        })
        .collect();
    Value::Array(Type::parse("a(ss)").expect("a valid type"), items)
}

/// Store an effective keyboard setting in dconf and preserve the undo.
pub(super) fn guided_setting(
    settings: &Settings,
    resolved: Option<&Resolved>,
    name: &str,
    value: &Value,
) -> Repair {
    let Some((schema, key)) = settings.key(INPUT_SOURCES, name) else {
        return Repair::None;
    };
    let Some(path) = schema.path.as_deref() else {
        return Repair::None;
    };
    if crate::settings::key_is_locked(resolved, settings) {
        return Repair::Refused(Reason::Locked);
    }
    Repair::Command(Command {
        command: set_command(schema, path, &key.name, value),
        undo: Some(restore_command(settings, schema, path, key)),
    })
}

/// One finding per conflict, with the command storing the wanted layouts
/// in the GNOME list when they all want the same.
fn propose(
    desktop: &mut Desktop<'_>,
    session: Session,
    conflicts: Vec<Conflict>,
    out: &mut Vec<Proposal>,
) -> Result<(), CheckError> {
    if conflicts.is_empty() {
        return Ok(());
    }
    let mut wanted: Vec<&(Vec<String>, Vec<String>)> =
        conflicts.iter().filter_map(|c| c.wants.as_ref()).collect();
    wanted.sort();
    wanted.dedup();
    let all_say = conflicts.iter().all(|c| c.wants.is_some());
    let single = match wanted[..] {
        [one] if all_say => Some(one.clone()),
        _ => None,
    };
    let gnome = gnome_sources(desktop, session)?.map(|(resolved, _)| resolved);
    let settings = desktop.settings()?;
    let repair = single.as_ref().map_or(Repair::None, |(layouts, variants)| {
        guided_setting(
            settings,
            gnome.as_ref(),
            "sources",
            &sources_value(layouts, variants),
        )
    });
    let fix = fix_summary(
        &repair,
        "Keep the layouts in one place: set them in the GNOME input sources and delete the other settings.",
    );
    for conflict in conflicts {
        let mut evidence = vec![conflict.evidence];
        if let Some(resolved) = &gnome {
            let note = format!("{INPUT_SOURCES} sources = {}", resolved.value.print());
            evidence.push(at(resolved.origin.path(), resolved.origin.line(), note));
        }
        let fix = match &repair {
            Repair::Command(_) => format!("{fix} Then delete the line."),
            _ => fix.clone(),
        };
        out.push(Proposal {
            finding: finding(
                LayoutConflicts::ID,
                Severity::Warning,
                FixClass::Guided,
                &[session],
                conflict.message,
                evidence,
                fix,
            ),
            repair: repair.clone(),
        });
    }
    Ok(())
}

/// Sway `input` lines that set the layout of one device.
fn device_layouts(desktop: &mut Desktop<'_>, out: &mut Vec<Proposal>) -> Result<(), CheckError> {
    let session_layout = resolve(desktop, Session::Sway)?;
    let (first, _) = session_layout.first();
    let config = desktop.wm(Session::Sway)?;
    for input in config.inputs.iter().filter(|i| {
        i.key == "xkb_layout" && i.identifier != "*" && !i.identifier.starts_with("type:")
    }) {
        out.push(Proposal::manual(finding(
            LayoutConflicts::ID,
            Severity::Info,
            FixClass::Guided,
            &[Session::Sway],
            format!(
                "input \"{}\" sets xkb_layout {} for that keyboard alone; the session's layout stays {first}",
                input.identifier, input.value
            ),
            vec![at(
                &input.place.path,
                Some(input.place.line),
                format!("input {} xkb_layout {}", input.identifier, input.value),
            )],
            "Nothing to do if the keyboard is meant to differ; otherwise delete the line.",
        )));
    }
    Ok(())
}

/// The sessions settling on different first layouts.
fn differing_sessions(
    desktop: &mut Desktop<'_>,
    out: &mut Vec<Proposal>,
) -> Result<(), CheckError> {
    let i3 = resolve(desktop, Session::I3)?;
    let sway = resolve(desktop, Session::Sway)?;
    let (name, other) = (i3.first(), sway.first());
    if name == other {
        return Ok(());
    }
    let show = |(layout, variant): &(String, String)| {
        if variant.is_empty() {
            layout.clone()
        } else {
            format!("{layout}({variant})")
        }
    };
    let evidence = [&i3, &sway]
        .iter()
        .filter_map(|l| {
            let path = l.origin.path.as_deref()?;
            let session = crate::wm_view::wm_name(l.session);
            Some(at(path, l.origin.line, format!("the {session} layouts")))
        })
        .collect();
    out.push(Proposal::manual(finding(
        LayoutConflicts::ID,
        Severity::Warning,
        FixClass::Guided,
        &[Session::I3, Session::Sway],
        format!(
            "The i3 session types {} from {} while the sway session types {} from {}",
            show(&name),
            i3.origin.describe(),
            show(&other),
            sway.origin.describe()
        ),
        evidence,
        "Set the layouts once in the GNOME input sources, which both sessions read when regolith-inputd is installed.",
    )));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wants(layout: &str, variant: &str) -> Option<Option<(Vec<String>, Vec<String>)>> {
        Some(Some(lists(layout, variant)))
    }

    #[test]
    fn setxkbmap_lines_name_their_layouts() {
        assert_eq!(setxkbmap("setxkbmap us"), wants("us", ""));
        assert_eq!(
            setxkbmap("setxkbmap -layout fr -variant azerty"),
            wants("fr", "azerty")
        );
        assert_eq!(
            setxkbmap("/usr/bin/setxkbmap -model pc105 de nodeadkeys"),
            wants("de", "nodeadkeys")
        );
        assert_eq!(setxkbmap("setxkbmap -layout us,de"), wants("us,de", ""));
        assert_eq!(setxkbmap("setxkbmap -option caps:escape"), Some(None));
        assert_eq!(setxkbmap("xset r rate 200"), None);
    }

    #[test]
    fn sources_are_xkb_pairs() {
        let (layouts, variants) = lists("us,fr", ",azerty");
        assert_eq!(
            sources_value(&layouts, &variants).print(),
            "[('xkb', 'us'), ('xkb', 'fr+azerty')]"
        );
    }
}
