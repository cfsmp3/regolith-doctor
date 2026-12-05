//! The `settings` area: effective GSettings per session, as `settings`
//! computes them for every key of every schema with a fixed path.

use std::collections::{BTreeMap, BTreeSet};

use doctor_core::gsettings::{self, Origin, Settings};
use doctor_core::{Context, Session};
use serde_json::{Value, json};

use super::change::{Change, CompareArea};

/// One key in one session.
#[derive(Debug, Clone, PartialEq)]
struct Row {
    /// The value as `gsettings get` prints it.
    value: String,
    /// Where it comes from, without the line.
    origin: Value,
    /// Whether that is the schema default.
    default: bool,
}

/// `(schema, path, key, session)`.
type Identity = (String, String, String, Session);

/// The settings rows of one side.
#[derive(Debug, Clone, Default)]
pub struct SettingsRows {
    rows: BTreeMap<Identity, Row>,
}

/// An origin as `settings --json` gives it, without its line.
fn origin(origin: &Origin) -> Value {
    match origin {
        Origin::User { path } => json!({ "kind": "user", "path": path }),
        Origin::Database { path, locked } => {
            json!({ "kind": "database", "path": path, "locked": locked })
        }
        Origin::Override { path, desktop, .. } => {
            json!({ "kind": "override", "path": path, "desktop": desktop })
        }
        Origin::Default { path, .. } => json!({ "kind": "default", "path": path }),
    }
}

/// Resolves every key of every schema with a fixed path in the given
/// sessions of one side.
pub fn read(cx: &Context, sessions: &[Session]) -> Result<SettingsRows, String> {
    let home = cx.home.as_deref().map(|h| h.to_string_lossy().into_owned());
    let model = Settings::load(&cx.fs, home.as_deref()).map_err(|e| e.to_string())?;
    let infos = gsettings::sessions(&cx.fs).map_err(|e| e.to_string())?;
    let mut rows = BTreeMap::new();
    for schema in model.schemas.values() {
        let Some(path) = &schema.path else {
            continue;
        };
        for (name, key) in &schema.keys {
            for info in infos.iter().filter(|i| sessions.contains(&i.session)) {
                let resolved = model.resolve(schema, path, key, &info.desktops);
                let row = Row {
                    value: resolved.value.print(),
                    origin: origin(&resolved.origin),
                    default: matches!(resolved.origin, Origin::Default { .. }),
                };
                let identity = (schema.id.clone(), path.clone(), name.clone(), info.session);
                rows.insert(identity, row);
            }
        }
    }
    Ok(SettingsRows { rows })
}

/// The changes between two sides' rows; without `all`, only for rows whose
/// origin is not the schema default on one side at least, or whose schema
/// is Regolith's own.
pub fn diff(before: &SettingsRows, after: &SettingsRows, all: bool) -> Vec<Change> {
    let identities: BTreeSet<&Identity> = before.rows.keys().chain(after.rows.keys()).collect();
    let mut changes = Vec::new();
    for identity in identities {
        let (schema, path, name, session) = identity;
        let (a, b) = (before.rows.get(identity), after.rows.get(identity));
        let touched = [a, b].into_iter().flatten().any(|r| !r.default);
        if !all && !touched && !schema.starts_with("org.regolith") {
            continue;
        }
        let key = format!("{schema}:{path}:{name}");
        let change = |kind, before, after| {
            Change::new(CompareArea::Settings, kind, key.clone(), before, after)
                .in_session(*session)
        };
        match (a, b) {
            (Some(a), None) => changes.push(change("removed", json!(a.value), Value::Null)),
            (None, Some(b)) => changes.push(change("added", Value::Null, json!(b.value))),
            (Some(a), Some(b)) if a.value != b.value => {
                changes.push(change("value", json!(a.value), json!(b.value)));
            }
            (Some(a), Some(b)) if a.origin != b.origin => {
                changes.push(change("origin", a.origin.clone(), b.origin.clone()));
            }
            _ => {}
        }
    }
    changes
}
