//! Whether i3 can start its gesture handler and receive swipe events.

use doctor_core::{Evidence, Finding, Severity};

use super::model::{Gestures, Handler, I3_PACKAGE, RWM, SWAY_PACKAGE, SWAY_PARTIAL};
use super::{Check, origin, report};
use crate::session::I3;

pub(super) fn run(model: &Gestures) -> Vec<Finding> {
    if !model.i3.installed || !(model.i3_package || model.sway_package) {
        return Vec::new();
    }
    let warning = |kind, message: String, evidence| {
        report(
            Check::I3.id(),
            Severity::Warning,
            I3,
            kind,
            message,
            evidence,
        )
    };
    let mut findings = Vec::new();
    let lone_rwm = match model.starts.as_slice() {
        [start] if start.handler == Handler::Rwm && !model.rwm_enabled() => Some(start),
        _ => None,
    };
    let not_started = if model.i3_handler_active() {
        None
    } else if !model.i3_package {
        Some((
            format!(
                "{SWAY_PACKAGE} is installed, but the i3 session has no {I3_PACKAGE} package to start its swipe handler"
            ),
            vec![
                Evidence::default().with_note(format!("{I3_PACKAGE} is missing")),
                Evidence::file(SWAY_PARTIAL),
            ],
        ))
    } else if let Some(path) = &model.replacement {
        Some((
            "The replacement touchpad partial starts no swipe handler for the i3 session"
                .to_owned(),
            vec![Evidence::file(path)],
        ))
    } else if let Some(start) = lone_rwm {
        let (reason, evidence) = if !model.rwm_marker {
            (
                "the binary is missing or lacks the gestures client",
                Evidence::file(RWM).with_note("Gestures client marker unavailable"),
            )
        } else {
            (
                "the gestures module is off",
                model.module.as_ref().map_or_else(
                    || {
                        Evidence::default()
                            .with_note("No active drop-in enables the gestures module")
                    },
                    |setting| {
                        origin(&setting.origin).with_note("Effective gestures.enabled is false")
                    },
                ),
            )
        };
        Some((
            format!("rwm gestures cannot start for the i3 session because {reason}"),
            vec![origin(&start.origin).with_note("rwm gestures"), evidence],
        ))
    } else {
        None
    };
    if let Some((message, evidence)) = not_started {
        findings.push(warning("not-started", message, evidence));
    }

    let old_server = model
        .starts
        .iter()
        .find(|start| model.start_enabled(start))
        .filter(|_| model.server_marker == Some(false));
    if let Some(start) = old_server {
        findings.push(warning(
            "old-server",
            "The Xorg server in the i3 session cannot deliver gesture events to the swipe handler"
                .to_owned(),
            vec![
                origin(&start.origin).with_note(handler_name(start.handler)),
                Evidence::file(model.xorg).with_note("InitGestureClassDeviceStruct marker missing"),
            ],
        ));
    }

    let position = |handler| {
        model
            .starts
            .iter()
            .position(|start| start.handler == handler && model.start_enabled(start))
    };
    let held = position(Handler::Helper).zip(position(Handler::Rwm));
    if let Some((helper, rwm)) = held {
        let evidence = [helper.min(rwm), helper.max(rwm)]
            .into_iter()
            .map(|index| {
                let start = &model.starts[index];
                origin(&start.origin).with_note(handler_name(start.handler))
            })
            .collect();
        findings.push(warning(
            "held",
            format!("Both {I3_PACKAGE} and rwm gestures start in the i3 session and share a display selection. One does nothing"),
            evidence,
        ));
    }
    findings
}

fn handler_name(handler: Handler) -> &'static str {
    match handler {
        Handler::Helper => I3_PACKAGE,
        Handler::Rwm => "rwm gestures",
    }
}
