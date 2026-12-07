//! NOTIF-001: who takes `org.freedesktop.Notifications` in each session.

use doctor_core::fix::{Proposal, Repair};
use doctor_core::session::notify::{self, Candidate, ROFICATION, ROFICATION_PARTIAL, Source};
use doctor_core::{CheckError, Evidence, Finding, FixClass, Severity};

use super::compositor::hide;
use super::{Grouped, NotificationDaemon, World, at, finding, the_sessions};
use crate::packager::Packager;

/// NOTIF-001.
pub(super) fn daemon(world: &World) -> Result<Vec<Finding>, CheckError> {
    Ok(daemon_fixes(world)?
        .into_iter()
        .map(|p| p.finding)
        .collect())
}

/// NOTIF-001 with its fixes: an autostart entry is hidden for the user as
/// COMP-002 hides one; a service file is left to the user.
pub(super) fn daemon_fixes(world: &World) -> Result<Vec<Proposal>, CheckError> {
    let autostart = world.autostart()?;
    let mut others: Grouped<String, Candidate> = Grouped::new();
    let mut none: Grouped<(), ()> = Grouped::new();
    for (session, items) in &autostart {
        let list = notify::candidates(&world.inputs, *session, items)?;
        let regolith = list.iter().any(|c| c.source == Source::Partial);
        if list.is_empty() {
            none.add((), *session, ());
        } else if regolith {
            for candidate in list.into_iter().filter(|c| c.source != Source::Partial) {
                others.add(candidate.path.clone(), *session, candidate);
            }
        }
    }
    let mut out = Vec::new();
    for (path, sessions, candidate) in others.into_iter() {
        let message = format!(
            "{} ({}) can take org.freedesktop.Notifications in {} before or instead of Regolith's {ROFICATION}",
            candidate.name,
            path,
            the_sessions(&sessions)
        );
        let evidence = vec![at(&path, candidate.line)];
        let item = candidate.id.as_ref().and_then(|id| {
            autostart
                .iter()
                .flat_map(|(_, items)| items)
                .find(|i| &i.id == id)
        });
        let fix = match item {
            Some(item) => hide(world, item)?,
            None => None,
        };
        let (repair, class, summary) = match fix {
            Some((edit, target)) => (
                Repair::Edits(vec![edit]),
                NotificationDaemon::FIX_CLASS,
                format!("Create {target} with Hidden=true, which hides the entry for you."),
            ),
            None if candidate.source == Source::Service => {
                let summary = match world.inputs.owner(&path)? {
                    Some(package) => {
                        let command = Packager(world.inputs.system).remove(&package);
                        format!("Remove {package}, which ships {path}: `{command}`.")
                    }
                    None => format!("Remove {path}."),
                };
                (Repair::None, FixClass::Guided, summary)
            }
            None => (
                Repair::None,
                FixClass::Guided,
                "Hide the entry for the user: put Hidden=true in a working copy in ~/.config/autostart.".to_owned(),
            ),
        };
        out.push(Proposal {
            finding: finding(
                NotificationDaemon::ID,
                Severity::Warning,
                &sessions,
                message,
                evidence,
                class,
                summary,
            ),
            repair,
        });
    }
    for ((), sessions, ()) in none.into_iter() {
        out.push(Proposal::manual(finding(
            NotificationDaemon::ID,
            Severity::Error,
            &sessions,
            format!(
                "Nothing takes notifications in {}: no notification daemon is installed or started",
                the_sessions(&sessions)
            ),
            vec![Evidence::file(ROFICATION_PARTIAL)],
            FixClass::Guided,
            format!(
                "Install Regolith's notification daemon: `{}`.",
                Packager(world.inputs.system).install(&["regolith-wm-rofication-ilia"])
            ),
        )));
    }
    Ok(out)
}
