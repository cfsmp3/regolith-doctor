//! Swipes whose commands or availability differ between the sessions.

use std::collections::BTreeMap;

use doctor_core::registry::CheckRun;
use doctor_core::wm::{ExecKind, Origin, Wm, commands};
use doctor_core::{CheckError, Context, Evidence, Finding, Session, Severity};

use super::model::{Gestures, Handler, Swipe, shipped};
use super::{Check, origin, report};
use crate::session::{BOTH, names};

fn warn(
    sessions: &[Session],
    kind: &str,
    swipe: &Swipe,
    reason: String,
    evidence: impl IntoIterator<Item = Evidence>,
) -> Finding {
    let swipe = swipe.label();
    let message = format!(
        "{swipe} in the {} session configuration: {reason}",
        names(sessions)
    );
    report(
        Check::Parity.id(),
        Severity::Warning,
        sessions,
        kind,
        message,
        std::iter::once(Evidence::default().with_note(swipe)).chain(evidence),
    )
}

fn launcher_reported(
    model: &Gestures,
    cx: &Context,
    run: &mut CheckRun,
    value: &str,
) -> Result<bool, CheckError> {
    let (keyword, command) = doctor_core::wm::lines::first_word(value.trim_start());
    if !keyword.eq_ignore_ascii_case("exec") {
        return Ok(false);
    }
    Ok(
        crate::keyboard::reports_x11_gesture_program(command, cx, run)?
            || crate::session::xwayland::reports_gesture_program(&model.world, command)?,
    )
}

pub(super) fn run(
    model: &Gestures,
    cx: &Context,
    run: &mut CheckRun,
) -> Result<Vec<Finding>, CheckError> {
    if !model.i3_handler_active()
        || !model.sway.installed
        || !model.sway_package
        || !model.sway_partial_loaded
    {
        return Ok(Vec::new());
    }
    let modes = crate::wm::command_modes(&model.sway);
    let mut findings = Vec::new();
    for (swipe, key) in shipped() {
        if let Some(value) = model.resource(Session::I3, &key) {
            let (sway_source, sway_value) = model
                .resource(Session::Sway, &key)
                .map_or((&value.origin, value.value.as_str()), |sway| {
                    (&sway.origin, sway.value.as_str())
                });
            let defined = model.sway.variables_in_force.uses_sway(sway_value);
            let names: Vec<_> = defined
                .iter()
                .filter_map(|name| {
                    let name = name.strip_prefix('$')?;
                    if name == "ilia.stylesheet" || !value.value.contains(&format!("${name}")) {
                        return None;
                    }
                    model.sway.variables.iter().rev().find(|v| v.name == name)
                })
                .collect();
            let sway_command = model.sway.variables_in_force.expand_sway(sway_value);
            if !names.is_empty() && !launcher_reported(model, cx, run, &sway_command)? {
                let source = value
                    .resource
                    .as_ref()
                    .and_then(|res| res.source.as_ref())
                    .or_else(|| {
                        model
                            .resource(Session::Sway, &key)
                            .and_then(|var| var.resource.as_ref()?.source.as_ref())
                    })
                    .unwrap_or(sway_source);
                let listed = names
                    .iter()
                    .map(|var| format!("${}", var.name))
                    .collect::<Vec<_>>()
                    .join(", ");
                findings.push(warn(
                    BOTH,
                    "variable",
                    &swipe,
                    format!("sway expands {listed}, while i3 receives the literal variable names"),
                    std::iter::once(origin(source).with_note(key.clone())).chain(
                        names
                            .into_iter()
                            .map(|var| origin(&var.origin).with_note(format!("${}", var.name))),
                    ),
                ));
            }
        }
        for session in [Session::I3, Session::Sway] {
            let Some(variable) = model.resource(session, &key) else {
                continue;
            };
            let value = if session == Session::Sway {
                model.sway.variables_in_force.expand_sway(&variable.value)
            } else {
                variable.value.clone()
            };
            if matches!(
                commands::judge(Wm::of(session), &value, &modes),
                commands::Verdict::Refused(_)
            ) && (session != Session::Sway || !launcher_reported(model, cx, run, &value)?)
            {
                let source = variable
                    .resource
                    .as_ref()
                    .and_then(|resource| resource.source.as_ref())
                    .unwrap_or(&variable.origin);
                let session_name = names(&[session]);
                findings.push(warn(
                    &[session],
                    "refused",
                    &swipe,
                    format!("{session_name} refuses {value:?}"),
                    [
                        origin(source).with_note(key.clone()),
                        Evidence::default().with_note(session_name),
                    ],
                ));
            }
        }
    }
    let stock: Vec<_> = shipped().map(|(swipe, _)| swipe).collect();
    let i3_swipes: BTreeMap<_, _> = model
        .starts
        .iter()
        .filter(|start| model.start_enabled(start))
        .flat_map(|start| start.swipes().map(move |swipe| (swipe.clone(), start)))
        .collect();

    let mut extra_sway: BTreeMap<Swipe, &Origin> = BTreeMap::new();
    for binding in model.sway_bindings.iter().filter(|binding| binding.home) {
        let extra = binding
            .concrete()
            .filter(|swipe| !stock.contains(swipe) && !i3_swipes.contains_key(swipe));
        if let Some(swipe) = extra {
            extra_sway.insert(swipe, &binding.origin);
        }
    }
    for (swipe, source) in extra_sway {
        findings.push(warn(
            &[Session::Sway],
            "one-session",
            &swipe,
            "the home binding has no i3 action".to_owned(),
            [origin(source)],
        ));
    }

    let mut extra_i3 = BTreeMap::new();
    for start in model.starts.iter().filter(|start| {
        start.home
            && start.kind == ExecKind::ExecAlways
            && start.handler == Handler::Helper
            && model.start_enabled(start)
    }) {
        for swipe in start.swipes() {
            if !stock.contains(swipe)
                && !model
                    .sway_bindings
                    .iter()
                    .any(|binding| binding.pairs(swipe))
            {
                extra_i3.insert(swipe, &start.origin);
            }
        }
    }
    for (swipe, source) in extra_i3 {
        findings.push(warn(
            &[Session::I3],
            "one-session",
            swipe,
            "the home helper binding has no sway action".to_owned(),
            [origin(source)],
        ));
    }
    Ok(findings)
}
