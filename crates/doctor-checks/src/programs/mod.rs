//! The checks that ask the real programs: what the window managers' own
//! checkers say (CFG-011), login scripts parsed by the shell that reads
//! them (SES-005) and font families fontconfig does not have (LOOK-004).
//!
//! The programs run only for the root `/` and never for a snapshot (see
//! [`doctor_core::spawn`]); elsewhere these checks are skipped with the
//! reason `needs-programs`. A `/tmp` the doctor cannot make its private
//! directories in makes them fail to run. CFG-011 is also skipped, with
//! the reason `runs-commands`, when a session it covers was not validated
//! because an include line would run a command.

mod fonts;
mod login;
mod wm;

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
                    Ok(self.fixes(cx)?.into_iter().map(|p| p.finding).collect())
                }

                fn fixes(&self, cx: &Context) -> Result<Vec<Proposal>, CheckError> {
                    if !cx.programs_allowed() {
                        return Ok(Vec::new());
                    }
                    $fixes(cx).map_err(run_error)
                }

                $(fn judge(&self, cx: &Context) -> Result<Judged, CheckError> {
                    if !cx.programs_allowed() {
                        return Ok(Judged::default());
                    }
                    let (proposals, unjudged) = $judge(cx).map_err(run_error)?;
                    Ok(Judged {
                        findings: proposals.into_iter().map(|p| p.finding).collect(),
                        unjudged,
                    })
                })?

                $(fn $extra(&self) -> bool {
                    true
                })*
            }
        )*

        /// Every check of this module, boxed for the registry.
        pub fn checks() -> Vec<Box<dyn Check>> {
            vec![$(Box::new($name)),*]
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
