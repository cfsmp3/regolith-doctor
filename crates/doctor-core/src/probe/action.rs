//! What the doctor does in the running session itself: a window manager
//! reload and a user unit restart.
//!
//! Neither changes a file. Each waits for the session's own confirmation:
//! the workspace event of a reload, the `JobRemoved` signal of the
//! restart's job.

use std::path::Path;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{
    DBUS_TIMEOUT, IPC_TIMEOUT, LiveEnv, SYSTEMD, SYSTEMD_MANAGER, SYSTEMD_PATH, dbus, ipc,
};
use crate::finding::Session;

/// How long an action waits for the session to confirm it.
pub const CONFIRM_TIMEOUT: Duration = Duration::from_secs(10);

/// What the doctor does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    /// Reload the window manager's configuration.
    Reload,
    /// Restart a user unit.
    RestartUnit,
}

impl Kind {
    /// The kind's word.
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Reload => "reload",
            Kind::RestartUnit => "restart-unit",
        }
    }
}

impl std::fmt::Display for Kind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// An action in the session a check judged.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionAction {
    /// What to do.
    pub kind: Kind,
    /// The window manager session.
    pub session: Session,
    /// The IPC socket path for a reload, the unit for a restart.
    pub target: String,
    /// The IPC socket of the session the action was planned in.
    pub socket: String,
}

impl SessionAction {
    /// A reload of the session answering on `socket`.
    pub fn reload(session: Session, socket: &str) -> SessionAction {
        SessionAction {
            kind: Kind::Reload,
            session,
            target: socket.to_owned(),
            socket: socket.to_owned(),
        }
    }

    /// A restart of `unit` for the session answering on `socket`.
    pub fn restart_unit(session: Session, socket: &str, unit: &str) -> SessionAction {
        SessionAction {
            kind: Kind::RestartUnit,
            session,
            target: unit.to_owned(),
            socket: socket.to_owned(),
        }
    }

    /// What the action does, as a sentence.
    pub fn describe(&self) -> String {
        match self.kind {
            Kind::Reload => format!(
                "reload the running {} configuration through {}",
                self.session, self.target
            ),
            Kind::RestartUnit => format!("restart the user unit {}", self.target),
        }
    }
}

/// How an action went.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Outcome {
    /// The session confirmed it.
    Done,
    /// The session refused it, or it did not have the effect wanted.
    Failed,
    /// No confirmation in time.
    Timeout,
}

impl Outcome {
    /// The outcome's word.
    pub fn as_str(self) -> &'static str {
        match self {
            Outcome::Done => "done",
            Outcome::Failed => "failed",
            Outcome::Timeout => "timeout",
        }
    }
}

/// An outcome with what the session said.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Verdict {
    /// How it went.
    pub outcome: Outcome,
    /// The window manager's error text, or the job result.
    pub detail: Option<String>,
}

impl Verdict {
    fn failed(detail: impl Into<String>) -> Verdict {
        Verdict {
            outcome: Outcome::Failed,
            detail: Some(detail.into()),
        }
    }

    fn timeout() -> Verdict {
        Verdict {
            outcome: Outcome::Timeout,
            detail: None,
        }
    }
}

/// The session answering `GET_VERSION` on `socket`, if any.
pub fn session_at(socket: &Path) -> Option<Session> {
    let version = ipc::Connection::connect(socket)
        .and_then(|mut c| c.request(ipc::GET_VERSION, b"", IPC_TIMEOUT))
        .ok()?;
    Some(
        if version.get("variant").and_then(Value::as_str) == Some("sway") {
            Session::Sway
        } else {
            Session::I3
        },
    )
}

/// Reloads the window manager answering on `socket`: on a connection of
/// its own, subscribes to workspace events, sends `reload` over another
/// one and waits for the workspace event whose change is `reload`. `Done` means the window
/// manager confirmed the reload; whether it took effect is for the caller
/// to judge.
pub fn reload(socket: &Path) -> Verdict {
    let ipc_failure = |e: ipc::IpcError| match e {
        ipc::IpcError::Timeout => Verdict::timeout(),
        other => Verdict::failed(other.to_string()),
    };
    // The command goes over a second connection: i3 sends the reload
    // event before it answers the command, and a connection waiting for a
    // reply passes over the events it reads.
    let connect = || ipc::Connection::connect(socket);
    let (mut events, mut commands) = match connect().and_then(|e| connect().map(|c| (e, c))) {
        Ok(pair) => pair,
        Err(e) => return ipc_failure(e),
    };
    if let Err(e) = events.subscribe(&["workspace"], IPC_TIMEOUT) {
        return ipc_failure(e);
    }
    let deadline = Instant::now() + CONFIRM_TIMEOUT;
    let reply = match commands.request(ipc::RUN_COMMAND, b"reload", IPC_TIMEOUT) {
        Ok(reply) => reply,
        Err(e) => return ipc_failure(e),
    };
    let first = reply.as_array().and_then(|r| r.first());
    if first
        .and_then(|r| r.get("success"))
        .and_then(Value::as_bool)
        == Some(false)
    {
        let error = first
            .and_then(|r| r.get("error"))
            .and_then(Value::as_str)
            .unwrap_or("the window manager refused to reload");
        return Verdict::failed(error);
    }
    let confirmed = events.wait_event(ipc::EVENT_WORKSPACE, deadline, |event| {
        event.get("change").and_then(Value::as_str) == Some("reload")
    });
    match confirmed {
        Ok(_) => Verdict {
            outcome: Outcome::Done,
            detail: None,
        },
        Err(e) => ipc_failure(e),
    }
}

/// Restarts a user unit: registers for the manager's `JobRemoved`
/// signal, resets the unit's failed state, starts it replacing any queued
/// job, and waits for the job's result.
pub fn restart_unit(env: &LiveEnv, unit: &str) -> Verdict {
    let call_failure = |e: dbus::CallError| match e {
        dbus::CallError::Timeout => Verdict::timeout(),
        other => Verdict::failed(other.to_string()),
    };
    let Some(address) = env.bus() else {
        return Verdict::failed("no session bus address");
    };
    let mut bus = match dbus::Connection::open(&address, DBUS_TIMEOUT) {
        Ok(bus) => bus,
        Err(dbus::ConnectError::Timeout) => return Verdict::timeout(),
        Err(e) => return Verdict::failed(e.to_string()),
    };
    let rule = format!(
        "type='signal',sender='{SYSTEMD}',path='{SYSTEMD_PATH}',interface='{SYSTEMD_MANAGER}',member='JobRemoved'"
    );
    let add_match = dbus::Call {
        destination: dbus::BUS_NAME,
        path: dbus::BUS_PATH,
        interface: dbus::BUS_NAME,
        member: "AddMatch",
        args: &[&rule],
    };
    if let Err(e) = bus.call(&add_match, DBUS_TIMEOUT) {
        return call_failure(e);
    }
    let reset_args = [unit];
    let reset = dbus::Call {
        destination: SYSTEMD,
        path: SYSTEMD_PATH,
        interface: SYSTEMD_MANAGER,
        member: "ResetFailedUnit",
        args: &reset_args,
    };
    // A unit that has not failed has no failed state to reset.
    let _ = bus.call(&reset, DBUS_TIMEOUT);
    let deadline = Instant::now() + CONFIRM_TIMEOUT;
    let start_args = [unit, "replace"];
    let start = dbus::Call {
        member: "StartUnit",
        args: &start_args,
        ..reset
    };
    let job = match bus.call(&start, DBUS_TIMEOUT) {
        Ok(body) => match body.first().and_then(dbus::Value::as_str) {
            Some(job) => job.to_owned(),
            None => return Verdict::failed("StartUnit returned no job"),
        },
        Err(e) => return call_failure(e),
    };
    let removed = bus.wait_signal(deadline, |message| {
        message.is_signal(SYSTEMD_MANAGER, "JobRemoved")
            && message.body.get(1).and_then(dbus::Value::as_str) == Some(job.as_str())
    });
    match removed {
        Ok(message) => match message.body.get(3).and_then(dbus::Value::as_str) {
            Some("done") => Verdict {
                outcome: Outcome::Done,
                detail: Some("done".to_owned()),
            },
            Some(result) => Verdict::failed(result),
            None => Verdict::failed("JobRemoved carried no result"),
        },
        Err(e) => call_failure(e),
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::os::unix::net::UnixListener;
    use std::thread;

    use super::ipc::tests::{frame, read_request};
    use super::*;

    /// A window manager that answers a reload the way i3 does: the
    /// subscription's event goes out before the command's reply.
    fn reload_with(reply: &'static [u8]) -> Verdict {
        let dir = crate::testutil::TempTree::new();
        let path = dir.path("ipc.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let peer = thread::spawn(move || {
            let (mut events, _) = listener.accept().unwrap();
            let (mut commands, _) = listener.accept().unwrap();
            assert_eq!(read_request(&mut events).0, ipc::SUBSCRIBE);
            events
                .write_all(&frame(ipc::SUBSCRIBE, br#"{"success":true}"#))
                .unwrap();
            let (kind, payload) = read_request(&mut commands);
            assert_eq!(
                (kind, payload.as_slice()),
                (ipc::RUN_COMMAND, &b"reload"[..])
            );
            events
                .write_all(&frame(
                    ipc::EVENT_BIT | ipc::EVENT_WORKSPACE,
                    br#"{"change":"reload"}"#,
                ))
                .unwrap();
            commands.write_all(&frame(ipc::RUN_COMMAND, reply)).unwrap();
        });
        let verdict = reload(&path);
        peer.join().unwrap();
        verdict
    }

    #[test]
    fn a_reload_is_confirmed_by_the_event_sent_before_the_reply() {
        assert_eq!(
            reload_with(br#"[{"success":true}]"#),
            Verdict {
                outcome: Outcome::Done,
                detail: None
            }
        );
    }

    #[test]
    fn a_refused_reload_fails_with_the_error_text() {
        assert_eq!(
            reload_with(br#"[{"success":false,"error":"no config"}]"#),
            Verdict::failed("no config")
        );
    }

    #[test]
    fn a_reload_without_a_session_is_not_done() {
        let dir = crate::testutil::TempTree::new();
        assert_eq!(reload(&dir.path("missing.sock")).outcome, Outcome::Failed);
    }
}
