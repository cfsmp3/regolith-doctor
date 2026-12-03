//! NOTIF-002: more than one rofication daemon.

use doctor_core::fix::{Command, Proposal, Repair};
use doctor_core::probe::view::{self, Queued};
use doctor_core::probe::{BUS_NOTIFICATIONS, NOTIFICATIONS};
use doctor_core::{CheckError, Severity};

use super::{Live, Rofications, probe};

/// The name rofication gives in `GetServerInformation`.
const ROFICATION: &str = "rofication";

/// A queued owner for messages: its unique name and process id.
fn describe(owner: &Queued) -> String {
    match owner.pid {
        Some(pid) => format!("{} (pid {pid})", owner.name),
        None => owner.name.clone(),
    }
}

pub(crate) fn daemons(live: &Live<'_>) -> Result<Vec<Proposal>, CheckError> {
    let Some(notifications) = view::notifications(live.probes) else {
        return Ok(Vec::new());
    };
    let is_rofication = |q: &&Queued| {
        q.server
            .as_ref()
            .and_then(|s| s.first())
            .is_some_and(|name| name == ROFICATION)
    };
    let daemons: Vec<&Queued> = notifications.queue.iter().filter(is_rofication).collect();
    let (Some(first), Some(newest)) = (notifications.queue.first(), daemons.last()) else {
        return Ok(Vec::new());
    };
    if daemons.len() < 2 {
        return Ok(Vec::new());
    }
    let queue: Vec<String> = notifications
        .queue
        .iter()
        .enumerate()
        .map(|(i, q)| format!("{}. {}", i + 1, describe(q)))
        .collect();
    let message = format!(
        "{} rofication daemons queue for {NOTIFICATIONS}: notifications are delivered to {}, but the bar and the viewer talk to the newest, {}",
        daemons.len(),
        describe(first),
        describe(newest)
    );
    let older: Vec<String> = daemons[..daemons.len() - 1]
        .iter()
        .filter_map(|q| q.pid.map(|p| p.to_string()))
        .collect();
    let finding = live
        .finding(Rofications::ID, Severity::Warning, message)
        .with_evidence(probe(
            BUS_NOTIFICATIONS,
            format!("queue: {}", queue.join(", ")),
        ));
    if older.is_empty() {
        return Ok(vec![Proposal::manual(finding.with_fix(
            Rofications::FIX_CLASS,
            "Stop every rofication daemon but the newest.",
        ))]);
    }
    let command = format!("kill {}", older.join(" "));
    Ok(vec![Proposal {
        finding: finding.with_fix(
            Rofications::FIX_CLASS,
            format!(
                "Run `{command}` in the session to stop every rofication daemon but the newest."
            ),
        ),
        repair: Repair::Command(Command {
            command,
            undo: None,
        }),
    }])
}
