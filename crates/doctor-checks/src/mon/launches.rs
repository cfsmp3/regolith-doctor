//! The calibration loaders started by each installed session.

use std::collections::BTreeSet;

use doctor_core::session::{autostart, join};
use doctor_core::wm::{base_name, program_words};
use doctor_core::{Area, CheckError, CheckId, Context, Evidence, Finding, Session, Severity};

use crate::display::commands::x_start_lines;
use crate::power::units::{self, Unit};

use super::{BOTH, FLASHBACK, Monitor, cached, markers, target};

const ID: CheckId = CheckId::new(Area::Mon, 3);
const COLOR_SCHEMA: &str = "org.gnome.settings-daemon.plugins.color";

pub(super) struct Loader {
    program: String,
    path: String,
    line: u32,
    curves: bool,
}

impl Loader {
    fn evidence(&self, kind: Option<&str>) -> Evidence {
        let note = kind.map_or_else(
            || format!("starts {}", self.program),
            |kind| format!("{kind}: starts {}", self.program),
        );
        Evidence::file(&self.path)
            .at_line(self.line)
            .with_note(note)
    }
}

/// Whether this is a loader, and if so whether it writes the gamma ramps.
fn qualifies(program: &str, args: &[String]) -> Option<bool> {
    let has = |options: &[&str]| args.iter().any(|arg| options.contains(&arg.as_str()));
    let suffix = |extensions: &[&str]| {
        args.iter()
            .filter_map(|arg| arg.rsplit_once('.'))
            .any(|(_, ext)| {
                extensions
                    .iter()
                    .any(|option| ext.eq_ignore_ascii_case(option))
            })
    };
    match program {
        "xiccd" => Some(false),
        "dispwin" if has(&["-L", "-I", "-x", "-X"]) || suffix(&["icc", "icm", "cal"]) => Some(true),
        "xcalib" if suffix(&["icc", "icm"]) && !has(&["-c", "-clear", "-p", "-printramps"]) => {
            Some(true)
        }
        _ => None,
    }
}

pub(super) fn read(
    cx: &Context,
    model: &Monitor,
    session: Session,
) -> Result<Vec<Loader>, CheckError> {
    let mut loaders = Vec::new();
    let mut add = |words: &[String], path: &str, line| {
        if let Some((word, args)) = words.split_first() {
            let program = base_name(word);
            if let Some(curves) = qualifies(program, args) {
                loaders.push(Loader {
                    program: program.to_owned(),
                    path: path.to_owned(),
                    line,
                    curves,
                });
            }
        }
    };
    for exec in &model.config(cx, session).execs {
        add(
            &program_words(&exec.command),
            &exec.origin.path,
            exec.origin.line,
        );
    }

    let inputs = model.inputs(cx)?;
    let session_model = model.session_model(cx, session)?;
    for item in autostart::evaluate(inputs, session_model)? {
        if !item.started() {
            continue;
        }
        let Some(entry) = item.winner else {
            continue;
        };
        if let Some(exec) = entry.keys.get("Exec") {
            if let Some(command) = entry.keys.string("Exec") {
                add(&program_words(&command), &entry.path, exec.line);
            }
        }
    }

    let home = model.home.as_deref();
    let target = target(session);
    let mut seen = BTreeSet::new();
    for dir in units::dirs(home) {
        let wants = join(&dir, &format!("{target}.wants"));
        for name in cx.fs.read_dir(&wants)? {
            if !seen.insert(name.clone()) || units::wanted(&cx.fs, home, target, &name)?.is_err() {
                continue;
            }
            if let Unit::Real { path, text } = units::find(&cx.fs, home, &name)? {
                if let Some(exec) = units::exec_start(&text) {
                    add(&exec.words, &path, exec.line);
                }
            }
        }
    }
    if session == Session::I3 {
        if let Some(home) = home {
            x_start_lines(&cx.fs, home, |path, line, text| {
                add(&program_words(text), path, line)
            })?;
        }
    }
    loaders.sort_by(|a, b| (&a.path, a.line).cmp(&(&b.path, b.line)));
    Ok(loaders)
}

pub(super) fn check(cx: &Context, model: &Monitor) -> Result<Vec<Finding>, CheckError> {
    let mut findings = Vec::new();
    for &session in BOTH {
        let Some(info) = model.session(session) else {
            continue;
        };
        let loaders = model.loaders(cx, session)?;
        let finding =
            |severity, message| Finding::new(ID, severity, message).with_sessions(&[session]);
        if session == Session::Sway {
            findings.extend(loaders.iter().map(|loader| {
                finding(Severity::Info,
                    "This X11 calibration loader reaches X programs through Xwayland only. Wayland-native programs are unaffected.")
                    .with_evidence(loader.evidence(Some("xwayland-only")))
            }));
            continue;
        }
        if loaders.len() >= 2 {
            findings.push(loaders.iter().enumerate().fold(
                finding(
                    Severity::Warning,
                    "Multiple calibration loaders start in i3 and fight over the same screen.",
                ),
                |finding, (i, loader)| {
                    finding.with_evidence(loader.evidence((i == 0).then_some("two-loaders")))
                },
            ));
        }
        if loaders.iter().any(|loader| loader.curves)
            && info.requires("org.gnome.SettingsDaemon.Color")
            && *cached(&model.flashback_color, || {
                Ok(markers(&cx.fs, FLASHBACK, [b"GfColorManager"])? == Some([true]))
            })?
            && model.setting(cx, session, COLOR_SCHEMA, "night-light-enabled")? == Some(true)
        {
            findings.extend(loaders.iter().filter(|loader| loader.curves).map(|loader| {
                finding(Severity::Warning,
                    "While Night Light is active, Regolith's GNOME Flashback colour manager keeps programming the gamma ramps and undoes this loader's calibration curves.")
                    .with_evidence(loader.evidence(Some("overwritten")))
            }));
        }
    }
    Ok(findings)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loader_flags_are_case_sensitive_and_profile_extensions_are_not() {
        for (command, expected) in [
            ("xiccd -n", Some(false)),
            ("dispwin -X", Some(true)),
            ("dispwin -x", Some(true)),
            ("dispwin -I", Some(true)),
            ("dispwin -L", Some(true)),
            ("dispwin -l", None),
            ("dispwin -i", None),
            ("dispwin -c", None),
            ("dispwin 'Proof Copy.CaL'", Some(true)),
            ("xcalib -P proof.IcM", Some(true)),
            ("xcalib -c proof.icc", None),
            ("xcalib -clear proof.icc", None),
            ("xcalib -p proof.icc", None),
            ("xcalib -printramps proof.icc", None),
            ("xcalib proof.cal", None),
            ("other proof.icc", None),
        ] {
            let words = program_words(command);
            assert_eq!(qualifies(&words[0], &words[1..]), expected, "{command}");
        }
    }
}
