use doctor_core::session::{
    Inputs,
    programs::{Resolution, resolve},
};
use doctor_core::{CheckError, Evidence, Finding, Session, Severity};

use super::{Recording, finding};

struct Shadow {
    foreign: String,
    packaged: String,
    owner: String,
}

fn shadow(input: &Inputs, name: &str, path: &[String]) -> Result<Option<Shadow>, CheckError> {
    let mut foreign = None;
    for dir in path {
        let Resolution::Found(found) = resolve(&input.fs, name, Some(std::slice::from_ref(dir)))?
        else {
            continue;
        };
        let Some(target) = input.fs.canonical(&found)? else {
            continue;
        };
        if let Some(owner) = input.owner(&target.to_string_lossy())? {
            return Ok(foreign.map(|foreign| Shadow {
                foreign,
                packaged: found,
                owner,
            }));
        }
        if foreign.is_none() {
            foreign = Some(found);
        }
    }
    Ok(None)
}

pub(super) fn run(recording: &Recording) -> Result<Vec<Finding>, CheckError> {
    let mut findings = Vec::new();
    for (session, path) in recording.world.models.iter().zip(&recording.paths) {
        let Some(path) = path else {
            continue;
        };
        let session = session.spec.session;
        for (name, kind) in [
            ("ffmpeg", "foreign-ffmpeg"),
            ("wf-recorder", "foreign-wf-recorder"),
        ] {
            if session == Session::I3 && name == "wf-recorder" {
                continue;
            }
            let Some(shadow) = shadow(&recording.world.inputs, name, path)? else {
                continue;
            };
            let consequence = if session == Session::Sway {
                "The frame-encode probe only checks its own ffmpeg build and cannot establish what the wf-recorder build can encode."
            } else {
                "This i3 recording build may lack x11grab or PulseAudio input. The helper's silent retry can leave the video without audio."
            };
            findings.push(finding(
                6,
                Severity::Warning,
                &[session],
                kind,
                format!("A foreign {name} shadows the packaged binary. {consequence}"),
                [
                    Evidence::file(shadow.foreign),
                    Evidence {
                        package: Some(shadow.owner),
                        ..Evidence::file(shadow.packaged)
                    },
                ],
                "Put the packaged binary earlier on the window manager's PATH.",
            ));
        }
    }
    Ok(findings)
}
