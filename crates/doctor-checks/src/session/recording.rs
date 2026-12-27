//! Screen-recording diagnostics from the files the sessions use.

mod commands;
mod destination;
mod encoder;
mod path;

use doctor_core::registry::{CheckRun, Judged};
use doctor_core::{
    Area, Check, CheckError, CheckId, CheckInfo, Context, Evidence, Finding, FixClass, Session,
    Severity,
};

use super::{BOTH, World};

const HELPER: &str = "/usr/bin/regolith-screen-record";

struct Recording {
    world: World,
    helper: encoder::Helper,
    paths: Vec<Option<Vec<String>>>,
}

impl Recording {
    fn load(cx: &Context) -> Result<Option<Self>, CheckError> {
        if !cx.fs.exists(HELPER)? {
            return Ok(None);
        }
        let world = World::read(cx)?;
        if world.models.is_empty() {
            return Ok(None);
        }
        let text = cx.fs.read_to_string(HELPER)?.unwrap_or_default();
        let helper = encoder::Helper::read(&text);
        let paths = world
            .models
            .iter()
            .map(|session| session.wm_path())
            .collect();
        Ok(Some(Self {
            world,
            helper,
            paths,
        }))
    }
}

type Evaluate = fn(&Recording) -> Result<Vec<Finding>, CheckError>;

struct RecordingCheck {
    info: CheckInfo,
    evaluate: Evaluate,
}

impl RecordingCheck {
    fn findings(&self, model: Option<&Recording>) -> Result<Vec<Finding>, CheckError> {
        model.map_or_else(|| Ok(Vec::new()), self.evaluate)
    }
}

impl Check for RecordingCheck {
    fn info(&self) -> CheckInfo {
        self.info
    }

    fn run(&self, cx: &Context) -> Result<Vec<Finding>, CheckError> {
        self.findings(Recording::load(cx)?.as_ref())
    }

    fn judge_in(&self, cx: &Context, run: &mut CheckRun) -> Result<Judged, CheckError> {
        let model = run.model(|| Recording::load(cx))?;
        Ok(Judged {
            findings: self.findings(model.as_ref())?,
            ..Judged::default()
        })
    }
}

pub(super) fn checks() -> Vec<Box<dyn Check>> {
    let cases: [(u16, &str, Evaluate); 4] = [
        (
            5,
            "Screen recording falls back to VP9 or fails to encode",
            encoder::run,
        ),
        (
            6,
            "A foreign recorder shadows the packaged binary",
            path::run,
        ),
        (
            7,
            "A user recording command cannot capture this session",
            commands::run,
        ),
        (
            8,
            "Screen recordings cannot be saved or appear outside Videos",
            destination::run,
        ),
    ];
    cases
        .into_iter()
        .map(|(number, title, evaluate)| {
            Box::new(RecordingCheck {
                info: CheckInfo {
                    id: CheckId::new(Area::Cap, number),
                    title,
                    sessions: BOTH,
                    fix_class: FixClass::ReportOnly,
                },
                evaluate,
            }) as Box<dyn Check>
        })
        .collect()
}

fn finding(
    number: u16,
    severity: Severity,
    sessions: &[Session],
    kind: &str,
    message: String,
    facts: impl IntoIterator<Item = Evidence>,
    guidance: impl Into<String>,
) -> Finding {
    let mut evidence = vec![note(kind)];
    evidence.extend(facts);
    super::finding(
        CheckId::new(Area::Cap, number),
        severity,
        sessions,
        message,
        evidence,
        FixClass::ReportOnly,
        guidance,
    )
}

fn note(text: impl Into<String>) -> Evidence {
    Evidence::default().with_note(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use doctor_core::{RootFs, testutil::TempTree};

    #[test]
    fn installed_helper_without_a_regolith_session_is_silent() {
        let tree = TempTree::new();
        tree.file(HELPER, "encodes libopenh264")
            .file("/etc/os-release", "ID=ubuntu\n")
            .file("/var/lib/dpkg/status", "");
        let mut cx = Context::new(RootFs::new(tree.root()).unwrap());
        cx.home = Some("/srv/user".into());
        for check in checks() {
            assert!(check.run(&cx).unwrap().is_empty(), "{}", check.info().id);
        }
    }
}
