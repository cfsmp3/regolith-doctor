//! `snapshot save`: record every probe's answer for replay with
//! `--snapshot`.

use std::path::Path;
use std::time::SystemTime;

use doctor_core::ExitStatus;
use doctor_core::probe::{Probes, snapshot};
use doctor_core::utc::Utc;
use serde::Serialize;

use crate::Failure;
use crate::cli::Global;

pub fn save(global: &Global, probes: &Probes, dir: &Path) -> Result<ExitStatus, Failure> {
    if global.snapshot.is_some() {
        return Err(Failure::Error(
            "snapshot save records the running session; it cannot replay --snapshot".into(),
        ));
    }
    if !crate::is_live_root(global) {
        return Err(Failure::Error(format!(
            "snapshot save records the running session; it cannot be used with --root {}",
            global.root.display()
        )));
    }
    let recorded_at = Utc::from_system(SystemTime::now()).rfc3339();
    let mut recording = probes.record();
    recording.recorded_at = Some(recorded_at);
    let path =
        snapshot::save(dir, &recording.to_json()).map_err(|e| Failure::Error(e.to_string()))?;
    if global.json {
        #[derive(Serialize)]
        struct Saved<'a> {
            schema_version: u32,
            snapshot: &'a str,
            session: Option<doctor_core::Session>,
        }
        crate::print_json(&Saved {
            schema_version: snapshot::SCHEMA_VERSION,
            snapshot: &path.to_string_lossy(),
            session: recording.session,
        })?;
    } else {
        match recording.session {
            Some(session) => println!("recorded the {session} session in {}", path.display()),
            None => println!(
                "recorded {} (no window manager session found)",
                path.display()
            ),
        }
    }
    Ok(ExitStatus::Clean)
}
