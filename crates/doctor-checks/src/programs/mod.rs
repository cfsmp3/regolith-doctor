//! The checks that ask the real programs: what the window managers' own
//! checkers say (CFG-011), login scripts parsed by the shell that reads
//! them (SES-005), font families fontconfig does not have (LOOK-004) and
//! characters no installed font has (LOOK-007).
//!
//! The programs run only for the root `/` and never for a snapshot (see
//! [`doctor_core::spawn`]); elsewhere these checks are skipped with the
//! reason `needs-programs`. A `/tmp` the doctor cannot make its private
//! directories in makes them fail to run. CFG-011 is also skipped, with
//! the reason `runs-commands`, when a session it covers was not validated
//! because an include line would run a command.

mod fonts;
mod glyphs;
pub(crate) mod login;
mod wm;

pub use glyphs::MissingGlyph;

use doctor_core::fix::Proposal;
use doctor_core::spawn::RunError;
use doctor_core::{
    Area, Check, CheckError, CheckId, CheckInfo, Context, Finding, FixClass, Judged, Session,
};

pub use wm::validate;

const BOTH: &[Session] = &[Session::I3, Session::Sway];

fn run_error(e: RunError) -> CheckError {
    CheckError::Other(e.to_string())
}

/// What a check's own judgement gives: its proposals.
type Fixes = fn(&Context) -> Result<Vec<Proposal>, RunError>;

/// A check's proposals and the sessions it could not judge, or why its
/// program could not run.
type Judging = Result<(Vec<Proposal>, Vec<(Session, &'static str)>), RunError>;

/// What a check's own judgement gives, with the sessions it could not judge.
type Judge = fn(&Context) -> Judging;

/// The proposals `fixes` makes for `cx`, or none when programs may not run
/// (`allowed`, [`Context::programs_allowed`]).
fn proposals(cx: &Context, allowed: bool, fixes: Fixes) -> Result<Vec<Proposal>, CheckError> {
    if !allowed {
        return Ok(Vec::new());
    }
    fixes(cx).map_err(run_error)
}

/// The findings `judge` makes for `cx` and the sessions it could not
/// judge, or nothing when programs may not run.
fn judged(cx: &Context, allowed: bool, judge: Judge) -> Result<Judged, CheckError> {
    if !allowed {
        return Ok(Judged::default());
    }
    let (proposals, unjudged) = judge(cx).map_err(run_error)?;
    Ok(Judged {
        findings: findings(proposals),
        unjudged,
    })
}

/// The findings of `proposals`.
fn findings(proposals: Vec<Proposal>) -> Vec<Finding> {
    proposals.into_iter().map(|p| p.finding).collect()
}

macro_rules! program_checks {
    ($($(#[$doc:meta])* $name:ident = $area:ident $number:literal, $class:ident, $title:literal, $fixes:path $(=> $judge:path)? $(, $extra:ident)*;)*) => {
        $(
            $(#[$doc])*
            #[derive(Debug, Clone, Copy, Default)]
            pub struct $name;

            impl $name {
                /// The check's id.
                pub const ID: CheckId = CheckId::new(Area::$area, $number);
                /// The fix class of the check.
                pub const FIX_CLASS: FixClass = FixClass::$class;
            }

            impl Check for $name {
                fn info(&self) -> CheckInfo {
                    CheckInfo {
                        id: Self::ID,
                        title: $title,
                        sessions: BOTH,
                        fix_class: Self::FIX_CLASS,
                    }
                }

                fn needs_programs(&self) -> bool {
                    true
                }

                fn run(&self, cx: &Context) -> Result<Vec<Finding>, CheckError> {
                    self.fixes(cx).map(findings)
                }

                fn fixes(&self, cx: &Context) -> Result<Vec<Proposal>, CheckError> {
                    proposals(cx, cx.programs_allowed(), $fixes)
                }

                $(fn judge(&self, cx: &Context) -> Result<Judged, CheckError> {
                    judged(cx, cx.programs_allowed(), $judge)
                })?

                $(fn $extra(&self) -> bool {
                    true
                })*
            }
        )*

        /// Every check of this module, boxed for the registry.
        pub fn checks() -> Vec<Box<dyn Check>> {
            vec![$(Box::new($name),)* Box::new(MissingGlyph)]
        }
    };
}

program_checks! {
    /// CFG-011: what i3 and sway themselves reject or warn about. See
    /// `docs/checks/CFG-011.md`.
    WmRejects = Cfg 11, ReportOnly, "The window manager itself rejects or warns about the config", wm::rejects => wm::judge;
    /// SES-005: login scripts that abort the session. See
    /// `docs/checks/SES-005.md`.
    LoginScripts = Ses 5, ReportOnly, "Login scripts that abort the session", login::scripts;
    /// LOOK-004: font families fontconfig does not have. See
    /// `docs/checks/LOOK-004.md`.
    MissingFont = Look 4, Guided, "Font named in the bar, look or Xresources is not installed", fonts::missing, has_commands;
}

#[cfg(test)]
mod tests {
    use super::*;
    use doctor_core::report::Skipped;
    use doctor_core::testutil::TempTree;
    use doctor_core::{RootFs, Severity};

    fn no_room() -> RunError {
        RunError::NoTmp(std::io::Error::other("no room"))
    }

    fn failing(_: &Context) -> Result<Vec<Proposal>, RunError> {
        Err(no_room())
    }

    fn failing_judge(_: &Context) -> Judging {
        Err(no_room())
    }

    fn one_finding(_: &Context) -> Judging {
        let finding = Finding::new(WmRejects::ID, Severity::Error, "sway reports: x");
        Ok((
            vec![Proposal::manual(finding)],
            vec![(Session::I3, Skipped::RUNS_COMMANDS)],
        ))
    }

    const NO_TMP: &str = "cannot make a private directory under /tmp (no room); the programs the doctor starts need a writable /tmp";

    #[test]
    fn the_checks_need_programs_and_find_nothing_without_them() {
        let tree = TempTree::new();
        let cx = Context::new(RootFs::new(tree.root()).unwrap());
        assert!(!cx.programs_allowed());
        let checks = checks();
        let ids: Vec<CheckId> = checks.iter().map(|c| c.info().id).collect();
        assert_eq!(
            ids,
            [
                WmRejects::ID,
                LoginScripts::ID,
                MissingFont::ID,
                MissingGlyph::ID
            ]
        );
        for check in &checks {
            assert!(check.needs_programs());
            assert_eq!(check.info().sessions, BOTH);
            assert!(check.run(&cx).unwrap().is_empty());
            assert_eq!(check.judge(&cx).unwrap(), Judged::default());
        }
        assert!(MissingFont.has_commands());
        assert_eq!(MissingFont::FIX_CLASS, FixClass::Guided);
        assert_eq!(WmRejects.info().fix_class, FixClass::ReportOnly);
    }

    #[test]
    fn where_programs_may_run_the_checks_answer_and_a_failed_run_is_their_error() {
        let tree = TempTree::new();
        let cx = Context::new(RootFs::new(tree.root()).unwrap());
        assert!(matches!(
            proposals(&cx, true, failing),
            Err(CheckError::Other(text)) if text == NO_TMP
        ));
        assert!(proposals(&cx, false, failing).unwrap().is_empty());
        // A tree with no session asks nothing and finds nothing.
        assert!(proposals(&cx, true, fonts::missing).unwrap().is_empty());
        assert!(matches!(
            judged(&cx, true, failing_judge),
            Err(CheckError::Other(text)) if text == NO_TMP
        ));
        assert_eq!(judged(&cx, false, one_finding).unwrap(), Judged::default());
        let (proposals, _) = one_finding(&cx).unwrap();
        assert_eq!(findings(proposals)[0].message, "sway reports: x");
        let judged = judged(&cx, true, one_finding).unwrap();
        assert_eq!(judged.findings[0].message, "sway reports: x");
        assert_eq!(judged.unjudged, [(Session::I3, Skipped::RUNS_COMMANDS)]);
    }
}
