use doctor_core::session::autostart;
use doctor_core::wm::{
    self,
    xwayland::{Mode, Xwayland},
};
use doctor_core::{CheckError, Finding, Session, Severity};

use super::{Recording, finding, note};
use crate::keyboard::remap::launches;
use crate::session::{at, xwayland};

fn recorder(session: Session, words: &[String]) -> Option<(&'static str, &str)> {
    let program = wm::base_name(words.first()?);
    match (session, program) {
        (Session::I3, "wf-recorder" | "wl-screenrec") => Some(("wlroots-recorder", program)),
        (Session::Sway, "kazam" | "byzanz-record" | "vokoscreen") => {
            Some(("x11-recorder", program))
        }
        (Session::Sway, "ffmpeg")
            if words[1..].windows(2).any(|pair| pair == ["-f", "x11grab"]) =>
        {
            Some(("x11-recorder", program))
        }
        _ => None,
    }
}

pub(super) fn run(recording: &Recording) -> Result<Vec<Finding>, CheckError> {
    let world = &recording.world;
    let input = &world.inputs;
    let Some(home) = input.home.as_deref() else {
        return Ok(Vec::new());
    };
    let wm_world = wm::World::read(&input.fs, Some(home));
    let mut findings = Vec::new();
    for model in &world.models {
        let session = model.spec.session;
        let config = wm_world.config(&input.fs, session);
        let items = autostart::evaluate(input, model)?;
        let xwayland_enabled = Xwayland::read(&config).mode != Mode::Disabled;
        let xwl = if session == Session::Sway && !xwayland_enabled {
            xwayland::commands_in(world, model, &config, Some(&items))?
        } else {
            Vec::new()
        };
        let wm_launches = launches::wm(&config, Some(home))
            .into_iter()
            .map(|launch| (launch, false));
        let autostarts = items
            .iter()
            .filter_map(launches::autostart_launch)
            .filter(|launch| {
                launch
                    .path
                    .strip_prefix(home.trim_end_matches('/'))
                    .is_some_and(|tail| tail.starts_with('/'))
            })
            .map(|launch| (launch, true));
        let mut seen = std::collections::BTreeSet::new();
        for (launch, auto) in wm_launches.chain(autostarts) {
            let words = wm::program_words(&launch.command);
            let Some((kind, program)) = recorder(session, &words) else {
                continue;
            };
            let already_reported = xwl
                .iter()
                .flat_map(|(_, row)| &row.evidence)
                .any(|evidence| {
                    evidence.path.as_deref() == Some(launch.path.as_str())
                        && evidence.line == (!auto).then_some(launch.line)
                })
                || (session == Session::Sway
                    && xwayland_enabled
                    && !launches::x11_tools(&launch.command).is_empty());
            if already_reported || !seen.insert((launch.path.clone(), launch.line)) {
                continue;
            }
            let reason = if session == Session::Sway {
                "it captures only XWayland's root window under sway"
            } else {
                "it requires a wlroots Wayland compositor"
            };
            findings.push(finding(
                7, Severity::Warning, &[session], kind,
                format!("{program} cannot capture the {session} session because {reason}."),
                [at(&launch.path, Some(launch.line)), note(program)],
                "Use a recorder that supports this session, or use the Regolith recording bindings.",
            ));
        }
    }
    Ok(findings)
}
