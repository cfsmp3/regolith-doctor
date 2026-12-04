//! DISP-001: kanshi's monitor profiles, judged by
//! [`doctor_core::kanshi`] (sway, when kanshi or regolith-displayd is
//! installed).
//!
//! - error: the configuration, or a file it includes, is refused; a
//!   profile file directly under the profile folder's `profiles/` moves to
//!   `invalid-profiles/` there, where regolith-displayd keeps the profiles
//!   kanshi refuses;
//! - warning: an output criterion holding `<Unknown>`;
//! - warning: an include reaching outside the home, or into another home
//!   below `/home`;
//! - warning: `kanshi.path` names another folder while the configuration
//!   includes nothing from it.
//!
//! A missing configuration is not reported: regolith-displayd writes it at
//! login.

use doctor_core::fix::{Edit, FileEdit, Proposal, Repair};
use doctor_core::kanshi::Kanshi;
use doctor_core::{CheckError, FileKind, FixClass, Session, Severity};

use crate::desktop::{Desktop, at, desktop_checks, finding};

/// The configuration the session's kanshi unit reads, inside the home.
pub const CONFIG: &str = ".config/regolith3/kanshi/config";

/// The default profile folder, inside the home.
const PROFILE_FOLDER: &str = ".config/regolith3/kanshi";

const SWAY: &[Session] = &[Session::Sway];

desktop_checks! {
    /// DISP-001: kanshi profiles kanshi refuses or cannot match. See
    /// `docs/checks/DISP-001.md`.
    KanshiProfiles = Disp 1, Guided, SWAY, files: true, commands: false, "Stale or broken kanshi profiles", evaluate;
}

/// A path with `.` and `..` components and repeated slashes removed.
fn normalize(path: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            part => parts.push(part),
        }
    }
    format!("/{}", parts.join("/"))
}

fn within(path: &str, folder: &str) -> bool {
    let folder = folder.trim_end_matches('/');
    path.strip_prefix(folder)
        .is_some_and(|rest| rest.starts_with('/'))
}

fn evaluate(desktop: &mut Desktop<'_>) -> Result<Vec<Proposal>, CheckError> {
    let Some(home) = desktop.home().map(str::to_owned) else {
        return Ok(Vec::new());
    };
    if !desktop.installed(Session::Sway)
        || !(desktop.has_package("kanshi")? || desktop.has_package("regolith-displayd")?)
    {
        return Ok(Vec::new());
    }
    let config = format!("{home}/{CONFIG}");
    let fs = &desktop.cx.fs;
    let Some(kanshi) = Kanshi::load(fs, &config, Some(&home))? else {
        return Ok(Vec::new());
    };
    let default_folder = format!("{home}/{PROFILE_FOLDER}");
    let folder =
        normalize(&desktop.expand_home(desktop.resources.value_or("kanshi.path", &default_folder)));
    let profiles = format!("{folder}/profiles");
    let mut out = Vec::new();

    for refusal in &kanshi.refusals {
        let name = refusal
            .path
            .strip_prefix(&format!("{profiles}/"))
            .filter(|name| !name.contains('/'));
        let movable = name.is_some()
            && fs.kind(&refusal.path)? == FileKind::File
            && desktop.in_home(&refusal.path)
            && desktop.in_home(&folder);
        let (repair, fix) = match name.filter(|_| movable) {
            Some(name) => {
                let to = format!("{folder}/invalid-profiles/{name}");
                (
                    Repair::Edits(vec![FileEdit {
                        path: refusal.path.clone(),
                        edit: Edit::Move { to: to.clone() },
                    }]),
                    format!(
                        "Move the profile to {to}, where regolith-displayd keeps refused profiles, and correct it there."
                    ),
                )
            }
            None => (
                Repair::None,
                "Correct the line; kanshi reads nothing until every file is accepted.".to_owned(),
            ),
        };
        let mut evidence = vec![at(&refusal.path, refusal.line, refusal.message.clone())];
        if refusal.path != kanshi.config {
            evidence.push(at(&kanshi.config, None, "the configuration kanshi reads"));
        }
        out.push(Proposal {
            finding: finding(
                KanshiProfiles::ID,
                Severity::Error,
                FixClass::Guided,
                SWAY,
                format!(
                    "kanshi refuses {}: {}; no monitor is arranged until it is corrected",
                    refusal.path, refusal.message
                ),
                evidence,
                fix,
            ),
            repair,
        });
    }

    for criterion in kanshi
        .criteria
        .iter()
        .filter(|c| c.name.contains("<Unknown>"))
    {
        let scope = match &criterion.profile {
            Some(profile) => format!("profile {profile}"),
            None => "a global output".to_owned(),
        };
        out.push(Proposal::manual(finding(
            KanshiProfiles::ID,
            Severity::Warning,
            FixClass::Guided,
            SWAY,
            format!(
                "The output \"{}\" of {scope} names an unidentified monitor, which never matches a connected screen",
                criterion.name
            ),
            vec![at(&criterion.path, Some(criterion.line), format!("output \"{}\"", criterion.name))],
            "Use the connector name (such as eDP-1) or the make, model and serial the compositor reports.",
        )));
    }

    for include in &kanshi.includes {
        let outside: Vec<&String> = include
            .targets
            .iter()
            .filter(|t| t.starts_with('/') && !within(&normalize(t), &home))
            .collect();
        if outside.is_empty() {
            continue;
        }
        let other_home = outside.iter().any(|t| within(&normalize(t), "/home"));
        let what = if other_home {
            "into another user's home"
        } else {
            "outside the home"
        };
        let mut evidence = vec![at(
            &include.path,
            Some(include.line),
            format!("include {}", include.written),
        )];
        evidence.extend(outside.iter().map(|t| at(t, None, "included")));
        out.push(Proposal::manual(finding(
            KanshiProfiles::ID,
            Severity::Warning,
            FixClass::Guided,
            SWAY,
            format!("The kanshi include {} reaches {what}", include.written),
            evidence,
            "Keep the profiles you use in your own kanshi folder and include them from there.",
        )));
    }

    if normalize(&folder) != normalize(&default_folder)
        && !kanshi.files.iter().any(|f| within(&normalize(f), &folder))
    {
        let mut evidence = Vec::new();
        if let Some(assignment) = desktop.resources.get("kanshi.path") {
            evidence.push(at(
                &assignment.path,
                Some(assignment.line),
                format!("kanshi.path: {}", assignment.value),
            ));
        }
        evidence.push(at(&kanshi.config, None, "the configuration kanshi reads"));
        out.push(Proposal::manual(finding(
            KanshiProfiles::ID,
            Severity::Warning,
            FixClass::Guided,
            SWAY,
            format!(
                "kanshi.path points at {folder}, where regolith-displayd saves profiles, but {} includes nothing from there",
                kanshi.config
            ),
            evidence,
            format!("Add `include {folder}/profiles/*` to {}.", kanshi.config),
        )));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_normalize() {
        assert_eq!(normalize("/home/u/./a//b/../c"), "/home/u/a/c");
        assert!(within("/home/u/a", "/home/u"));
        assert!(!within("/home/user2/a", "/home/u"));
    }
}
