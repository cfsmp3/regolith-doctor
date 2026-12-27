//! The gesture inputs shared by the session checks.

mod i3;
mod model;
mod parity;
mod second;
mod sway;

use doctor_core::fix::Proposal;
use doctor_core::registry::CheckRun;
use doctor_core::wm::Origin;
use doctor_core::{
    Area, Check as DoctorCheck, CheckError, CheckId, CheckInfo, Context, Evidence, Finding,
    FixClass, Judged, Session, Severity,
};

use super::{BOTH, I3, SWAY, at};
use model::Gestures;

#[derive(Debug, Clone, Copy)]
enum Check {
    I3 = 10,
    Sway,
    Parity,
    Second,
}

impl Check {
    fn id(self) -> CheckId {
        CheckId::new(Area::Input, self as u16)
    }
}

pub(super) fn checks() -> Vec<Box<dyn DoctorCheck>> {
    [Check::I3, Check::Sway, Check::Parity, Check::Second]
        .into_iter()
        .map(|check| Box::new(check) as Box<dyn DoctorCheck>)
        .collect()
}

impl DoctorCheck for Check {
    fn info(&self) -> CheckInfo {
        let (title, sessions) = match self {
            Self::I3 => ("i3 touchpad swipes cannot reach their handler", I3),
            Self::Sway => (
                "sway touchpad swipes differ from the packaged bindings",
                SWAY,
            ),
            Self::Parity => ("Touchpad swipes differ between i3 and sway", BOTH),
            Self::Second => ("A second touchpad gesture handler starts", BOTH),
        };
        CheckInfo {
            id: self.id(),
            title,
            sessions,
            fix_class: FixClass::ReportOnly,
        }
    }

    fn run(&self, cx: &Context) -> Result<Vec<Finding>, CheckError> {
        Ok(self.judge_in(cx, &mut CheckRun::default())?.findings)
    }

    fn judge_in(&self, cx: &Context, run: &mut CheckRun) -> Result<Judged, CheckError> {
        let model = run
            .model(|| Gestures::read(cx).map(std::sync::Arc::new))?
            .clone();
        let findings = match self {
            Self::I3 => i3::run(&model),
            Self::Sway => sway::run(&model),
            Self::Parity => parity::run(&model, cx, run)?,
            Self::Second => second::run(&model)?,
        };
        Ok(Judged {
            findings,
            ..Judged::default()
        })
    }

    fn fixes_in(&self, cx: &Context, run: &mut CheckRun) -> Result<Vec<Proposal>, CheckError> {
        Ok(self
            .judge_in(cx, run)?
            .findings
            .into_iter()
            .map(Proposal::manual)
            .collect())
    }
}

fn origin(source: &Origin) -> Evidence {
    at(&source.path, Some(source.line))
}

fn report(
    id: doctor_core::CheckId,
    severity: Severity,
    sessions: &[Session],
    kind: &str,
    message: String,
    evidence: impl IntoIterator<Item = Evidence>,
) -> Finding {
    evidence.into_iter().fold(
        Finding::new(id, severity, message)
            .with_sessions(sessions)
            .with_evidence(Evidence::default().with_note(kind)),
        Finding::with_evidence,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::fixture::{context, regolith};
    use model::{I3_PACKAGE, I3_PARTIAL};

    #[test]
    fn shared_run_keeps_the_handler_start_seen_by_its_first_check() {
        let tree = regolith(&format!(
            "Package: {I3_PACKAGE}\nStatus: install ok installed\nArchitecture: amd64\nVersion: 1.0-1\n\n"
        ));
        let config = "/etc/regolith/i3/config";
        tree.file(
            config,
            format!("include {I3_PARTIAL}\nexec /usr/bin/fusuma\n"),
        )
        .file(I3_PARTIAL, format!("exec_always {I3_PACKAGE}\n"));
        let cx = context(&tree);
        let gestures = Gestures::read(&cx).unwrap();
        assert!(gestures.config(Session::Gnome).is_none());
        let mut run = CheckRun::default();
        assert!(
            Check::I3
                .judge_in(&cx, &mut run)
                .unwrap()
                .findings
                .is_empty()
        );
        let fresh = Check::Second.run(&cx).unwrap();
        assert_eq!(fresh.len(), 1);
        tree.file(config, "exec /usr/bin/fusuma\n");
        let cached = Check::Second.judge_in(&cx, &mut run).unwrap().findings;
        assert_eq!(cached.len(), 1);
        assert_eq!(cached[0].message, fresh[0].message);
        assert_eq!(Check::Second.fixes_in(&cx, &mut run).unwrap().len(), 1);
        assert!(Check::Second.run(&cx).unwrap().is_empty());
    }
}
