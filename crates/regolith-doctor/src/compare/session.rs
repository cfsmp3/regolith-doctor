//! The `session` area: how each installed session is put together, as
//! `session` computes it: environment, autostart, portals, notification
//! owners and desktops.

use std::collections::{BTreeMap, BTreeSet};

use doctor_core::session::env::{Scope, Value as EnvValue, Var};
use doctor_core::session::{Inputs, SessionModel, autostart, notify, portal};
use doctor_core::{Context, Session};
use serde_json::{Value, json};

use super::change::{Change, CompareArea};

/// One variable in one scope: its value (`null` unset, `true` unknown) and
/// the `(layer, path)` of every assignment behind it.
#[derive(Debug, Clone, PartialEq)]
struct EnvState {
    value: Value,
    origin: Vec<(&'static str, Option<String>)>,
}

/// One autostart id: whether it starts (`started`, or the reason it does
/// not) and the winning file.
#[derive(Debug, Clone, PartialEq, Eq)]
struct AutostartState {
    outcome: &'static str,
    path: Option<String>,
}

/// One session's composition.
#[derive(Debug, Clone, Default)]
struct Composition {
    environment: BTreeMap<String, EnvState>,
    autostart: BTreeMap<String, AutostartState>,
    portals: BTreeMap<&'static str, Option<String>>,
    notifications: BTreeSet<String>,
    desktops: Vec<String>,
}

/// The installed sessions of one side.
#[derive(Debug, Clone, Default)]
pub struct Sessions {
    sessions: BTreeMap<Session, Composition>,
}

fn env_state(var: &Var) -> EnvState {
    EnvState {
        value: match &var.value {
            EnvValue::Set(text) => json!(text),
            EnvValue::Unknown => json!(true),
        },
        origin: var
            .origin
            .iter()
            .map(|o| {
                let path = if o.layer.is_builtin() {
                    None
                } else {
                    o.path.clone()
                };
                (o.layer.as_str(), path)
            })
            .collect(),
    }
}

/// Builds the session model of every session installed on one side (by
/// its session package, as `session` lists them).
pub fn read(cx: &Context) -> Result<Sessions, String> {
    let error = |e: doctor_core::FsError| e.to_string();
    let inputs = Inputs::read(cx).map_err(error)?;
    let mut sessions = BTreeMap::new();
    for spec in inputs.sessions() {
        let model = SessionModel::build(&inputs, spec).map_err(error)?;
        let mut environment = BTreeMap::new();
        for (scope, name) in [
            (Scope::Session, "session"),
            (Scope::WindowManager, "window_manager"),
        ] {
            for (var, value) in model.env.scope(scope) {
                environment.insert(format!("env.{name}.{var}"), env_state(value));
            }
        }
        let items = autostart::evaluate(&inputs, &model).map_err(error)?;
        let autostart = items
            .iter()
            .map(|item| {
                let state = AutostartState {
                    outcome: item.reason.map_or("started", autostart::Reason::as_str),
                    path: item.winner.as_ref().map(|w| w.path.clone()),
                };
                (format!("autostart.{}", item.id), state)
            })
            .collect();
        let portals = portal::evaluate(&inputs, &model)
            .map_err(error)?
            .choices
            .iter()
            .map(|(iface, choice)| (*iface, choice.backend().map(str::to_owned)))
            .collect();
        let notifications = notify::candidates(&inputs, model.spec.session, &items)
            .map_err(error)?
            .into_iter()
            .map(|c| c.name)
            .collect();
        let composition = Composition {
            environment,
            autostart,
            portals,
            notifications,
            desktops: model.desktops.clone(),
        };
        sessions.insert(spec.session, composition);
    }
    Ok(Sessions { sessions })
}

fn text(value: Option<&String>) -> Value {
    value.map_or(Value::Null, |v| json!(v))
}

fn origins(state: &EnvState) -> Value {
    let list: Vec<Value> = state
        .origin
        .iter()
        .map(|(layer, path)| json!({ "layer": layer, "path": path }))
        .collect();
    Value::Array(list)
}

fn compare_session(a: &Composition, b: &Composition, session: Session) -> Vec<Change> {
    let mut changes = Vec::new();
    let mut push = |kind, key: &str, before, after| {
        changes
            .push(Change::new(CompareArea::Session, kind, key, before, after).in_session(session));
    };
    let vars: BTreeSet<&String> = a.environment.keys().chain(b.environment.keys()).collect();
    for key in vars {
        let (x, y) = (a.environment.get(key), b.environment.get(key));
        let value = |s: Option<&EnvState>| s.map_or(Value::Null, |s| s.value.clone());
        // A variable both sides set to one value can still come from
        // elsewhere; one set on one side only has another value.
        match (x, y) {
            (Some(x), Some(y)) if x.value == y.value && x.origin != y.origin => {
                push("origin", key, origins(x), origins(y));
            }
            (Some(x), Some(y)) if x.value == y.value => {}
            _ => push("value", key, value(x), value(y)),
        }
    }
    let ids: BTreeSet<&String> = a.autostart.keys().chain(b.autostart.keys()).collect();
    for key in ids {
        match (a.autostart.get(key), b.autostart.get(key)) {
            (Some(x), None) => push("removed", key, json!(x.outcome), Value::Null),
            (None, Some(y)) => push("added", key, Value::Null, json!(y.outcome)),
            (Some(x), Some(y)) if x.outcome != y.outcome => {
                push("started", key, json!(x.outcome), json!(y.outcome));
            }
            (Some(x), Some(y)) if x.path != y.path => {
                push("origin", key, text(x.path.as_ref()), text(y.path.as_ref()));
            }
            _ => {}
        }
    }
    let interfaces: BTreeSet<&&str> = a.portals.keys().chain(b.portals.keys()).collect();
    for iface in interfaces {
        let backend = |c: &Composition| c.portals.get(iface).cloned().flatten();
        let (x, y) = (backend(a), backend(b));
        if x != y {
            push(
                "value",
                &format!("portal.{iface}"),
                text(x.as_ref()),
                text(y.as_ref()),
            );
        }
    }
    for name in a.notifications.symmetric_difference(&b.notifications) {
        let key = format!("notifications.{name}");
        if a.notifications.contains(name) {
            push("removed", &key, json!(name), Value::Null);
        } else {
            push("added", &key, Value::Null, json!(name));
        }
    }
    if a.desktops != b.desktops {
        push("value", "desktops", json!(a.desktops), json!(b.desktops));
    }
    changes
}

/// The changes between two sides' sessions, for the given sessions that
/// both sides have.
pub fn diff(before: &Sessions, after: &Sessions, sessions: &[Session]) -> Vec<Change> {
    sessions
        .iter()
        .filter_map(|s| Some((s, before.sessions.get(s)?, after.sessions.get(s)?)))
        .flat_map(|(s, a, b)| compare_session(a, b, *s))
        .collect()
}
