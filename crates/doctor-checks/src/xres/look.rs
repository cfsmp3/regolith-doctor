//! XRES-006: the look cannot load.
//!
//! Reported for the sessions concerned:
//!
//! - `regolith.look.path` set to something that is not an existing
//!   directory (missing, empty, relative, starting with `~`): the session
//!   uses the default look instead (a warning);
//! - a setting only i3 can read (a quoted value or a loose pattern): sway
//!   uses the default look (a warning);
//! - `regolith.look.path` set to a folder without a `root` file: the
//!   session loads no look at all (an error);
//! - no look folder at all (an error).
//!
//! The session scripts fall back to the default look when the setting
//! names no directory, so the session still looks like Regolith: the user
//! only misses the look they chose. When no look loads, the window manager
//! and the bar run on their built-in defaults.

use doctor_core::xres::db::Definition;
use doctor_core::xres::session::{self, LOOK_KEY, LOOK_ROOT, LookChoice};
use doctor_core::xres::xrm;
use doctor_core::{CheckError, Context, Evidence, FileKind, Finding, FixClass, Session, Severity};

use super::{Facts, LookProblem, finding, text};
use crate::packager::Packager;

/// What is wrong with one setting.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Problem {
    NotAbsolute,
    NoDirectory,
    NoRoot,
    OnlyI3,
}

impl Problem {
    /// A fallback to the default look is a warning; no look at all is an
    /// error.
    fn severity(&self) -> Severity {
        match self {
            Problem::NotAbsolute | Problem::NoDirectory | Problem::OnlyI3 => Severity::Warning,
            Problem::NoRoot => Severity::Error,
        }
    }
}

/// The advice for a look path: `regolith-look set`, and the package for a
/// folder of the shipped looks.
fn advice(path: &str, packager: Packager) -> String {
    let name = path
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or_default();
    let shipped = path
        .strip_prefix(LOOK_ROOT)
        .is_some_and(|rest| rest.trim_matches('/') == name && !name.is_empty());
    if shipped {
        format!(
            "Install the look with `{}`, or choose an installed one with `regolith-look set <name>`.",
            packager.install(&[&format!("regolith-look-{name}")])
        )
    } else {
        "Choose an installed look with `regolith-look set <name>`.".to_owned()
    }
}

pub(super) fn run(cx: &Context) -> Result<Vec<Finding>, CheckError> {
    let Some(facts) = Facts::gather(cx)? else {
        return Ok(Vec::new());
    };
    // (setting, problem, path as read) → sessions.
    let mut problems: Vec<(Definition, Problem, String, Vec<Session>)> = Vec::new();
    let mut note =
        |def: &Definition, problem: Problem, path: String, session: Session| match problems
            .iter_mut()
            .find(|(d, p, _, _)| d.path == def.path && d.line == def.line && *p == problem)
        {
            Some((_, _, _, sessions)) => {
                if !sessions.contains(&session) {
                    sessions.push(session);
                }
            }
            None => problems.push((def.clone(), problem, path, vec![session])),
        };
    let judge = |choice: &LookChoice| -> Option<(Definition, Problem, String)> {
        let def = choice.setting.clone()?;
        let path = text(choice.setting_path.as_deref().unwrap_or_default());
        if !choice.from_setting {
            let problem = if path.starts_with('/') {
                Problem::NoDirectory
            } else {
                Problem::NotAbsolute
            };
            return Some((def, problem, path));
        }
        choice
            .root
            .is_none()
            .then_some((def, Problem::NoRoot, path))
    };
    for choice in &facts.i3.looks {
        if let Some((def, problem, path)) = judge(choice) {
            note(&def, problem, path, Session::I3);
        }
    }
    let i3_usable = facts
        .i3
        .look()
        .setting
        .clone()
        .filter(|_| facts.i3.look().from_setting && facts.i3.look().root.is_some());
    // A setting i3 reads as a usable look although it is quoted or a loose
    // pattern: sway, which reads exactly `regolith.look.path` as stored,
    // cannot use it.
    let only_i3 = i3_usable.filter(|def| {
        def.value.first() == Some(&b'"')
            || (def.name != LOOK_KEY.as_bytes() && xrm::is_pattern(&def.name))
    });
    if let Some(def) = &only_i3 {
        let path = text(&xrm::xlib_value(&def.value));
        note(def, Problem::OnlyI3, path, Session::Sway);
    }
    for choice in &facts.sway.looks {
        if let Some((def, problem, path)) = judge(choice) {
            let same = only_i3
                .as_ref()
                .is_some_and(|d| d.path == def.path && d.line == def.line);
            if !same {
                note(&def, problem, path, Session::Sway);
            }
        }
    }
    let mut findings = Vec::new();
    for (def, problem, path, sessions) in problems {
        let name = text(&def.name);
        let message = match problem {
            Problem::NotAbsolute => format!(
                "`{name}` is `{path}`, which is not an absolute path to a folder, so the default look loads instead"
            ),
            Problem::NoDirectory => format!(
                "`{name}` names {path}, which is not an existing folder, so the default look loads instead"
            ),
            Problem::NoRoot => format!(
                "`{name}` names {path}, a folder without a `root` file, so no look loads at all"
            ),
            Problem::OnlyI3 => format!(
                "only i3 can read `{name}` (a quoted value or a pattern), so sway loads the default look instead"
            ),
        };
        let fix = match problem {
            Problem::OnlyI3 => format!(
                "Write the setting as `regolith.look.path: {}` without quotes, or use `regolith-look set <name>`.",
                xrm::xlib_value(&def.value).escape_ascii()
            ),
            _ => advice(&path, Packager::of(&cx.fs)),
        };
        findings.push(finding(
            LookProblem::ID,
            problem.severity(),
            &sessions,
            message,
            Evidence::file(&def.path)
                .at_line(def.line)
                .with_note(format!("{name}: {}", text(&def.value))),
            FixClass::ReportOnly,
            fix,
        ));
    }
    let mut no_folder = session::look_folders(&cx.fs, LOOK_ROOT).is_empty();
    if let Some(home) = &facts.home {
        no_folder &= session::look_folders(&cx.fs, &home.looks()).is_empty();
    }
    if no_folder {
        let sessions: Vec<Session> = [Session::I3, Session::Sway]
            .into_iter()
            .filter(|s| facts.session(*s).look().root.is_none())
            .collect();
        if !sessions.is_empty() {
            let exists = cx.fs.kind(LOOK_ROOT).ok() == Some(FileKind::Dir);
            findings.push(finding(
                LookProblem::ID,
                Severity::Error,
                &sessions,
                format!(
                    "no look is installed: {LOOK_ROOT} {} no look folder",
                    if exists {
                        "holds"
                    } else {
                        "is missing, so there is"
                    }
                ),
                Evidence::file(LOOK_ROOT),
                FixClass::ReportOnly,
                format!(
                    "Install a look, for example `{}`, then run `regolith-look set default`.",
                    Packager::of(&cx.fs).install(&["regolith-look-default"])
                ),
            ));
        }
    }
    Ok(findings)
}
