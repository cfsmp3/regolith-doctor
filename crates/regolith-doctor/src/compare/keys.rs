//! The `keys` area: effective resources per session, as `keys` computes
//! them, compared without line numbers.

use std::collections::{BTreeMap, BTreeSet};

use doctor_core::xres::catalogue::{self, Reader};
use doctor_core::xres::session::{self, HomeFiles, Resolved};
use doctor_core::{Context, Session};
use serde_json::{Value, json};

use super::change::{Change, CompareArea};

/// One key in one session, lines left out.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct KeyState {
    /// The value the session's lookup finds.
    value: Option<String>,
    /// The entry that supplied it and the file it was set in.
    origin: Option<(String, String)>,
    /// The `(path, variable, default)` of every reader.
    readers: BTreeSet<(String, String, String)>,
}

/// The look a session selected.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Look {
    folder: Option<String>,
    source: &'static str,
}

/// The resources of one side.
#[derive(Debug, Clone, Default)]
pub struct Keys {
    /// Every key `keys` lists, per key and session.
    keys: BTreeMap<String, BTreeMap<Session, KeyState>>,
    /// The look of each session.
    looks: BTreeMap<Session, Look>,
}

fn lossy(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn state(resolved: &Resolved, key: &[u8], readers: &[Reader]) -> KeyState {
    let definition = resolved.lookup(key).map(|e| &e.definition);
    KeyState {
        value: definition.map(|d| lossy(&d.value)),
        origin: definition.map(|d| (lossy(&d.name), d.path.clone())),
        readers: readers
            .iter()
            .filter(|r| r.key.as_bytes() == key)
            .map(|r| (r.path.clone(), r.variable.clone(), r.default.clone()))
            .collect(),
    }
}

/// Resolves both sessions of one side and lists every key `keys` would:
/// the entry names of both sessions' resources and every key their window
/// manager configuration reads.
pub fn read(cx: &Context) -> Keys {
    let home = cx
        .home
        .as_deref()
        .and_then(|p| p.to_str())
        .map(HomeFiles::new);
    let sessions = [Session::I3, Session::Sway];
    let resolved: Vec<Resolved> = sessions
        .iter()
        .map(|s| session::resolve(&cx.fs, home.as_ref(), *s))
        .collect();
    let catalogues: Vec<Vec<Reader>> = sessions
        .iter()
        .map(|s| catalogue::readers(&cx.fs, home.as_ref(), *s))
        .collect();
    let mut listed: BTreeSet<Vec<u8>> = BTreeSet::new();
    for r in &resolved {
        listed.extend(r.db.entries().map(|e| e.definition.name.clone()));
    }
    for c in &catalogues {
        listed.extend(c.iter().map(|r| r.key.as_bytes().to_vec()));
    }
    let keys = listed
        .iter()
        .map(|key| {
            let per_session = sessions
                .iter()
                .zip(resolved.iter().zip(&catalogues))
                .map(|(s, (r, c))| (*s, state(r, key, c)))
                .collect();
            (lossy(key), per_session)
        })
        .collect();
    let looks = sessions
        .iter()
        .zip(&resolved)
        .map(|(s, r)| {
            let look = r.look();
            let source = if look.from_setting {
                "setting"
            } else {
                "default"
            };
            let folder = look.folder.clone();
            (*s, Look { folder, source })
        })
        .collect();
    Keys { keys, looks }
}

fn text(value: &Option<String>) -> Value {
    value.as_ref().map_or(Value::Null, |v| json!(v))
}

fn origin(state: &KeyState) -> Value {
    state.origin.as_ref().map_or(
        Value::Null,
        |(entry, path)| json!({ "entry": entry, "path": path }),
    )
}

fn readers(state: &KeyState) -> Value {
    let readers: Vec<Value> = state
        .readers
        .iter()
        .map(|(path, variable, default)| {
            json!({ "path": path, "variable": variable, "default": default })
        })
        .collect();
    Value::Array(readers)
}

fn look(look: Option<&Look>) -> Value {
    look.map_or(
        Value::Null,
        |l| json!({ "folder": l.folder, "source": l.source }),
    )
}

/// The changes between two sides' resources in the given sessions. A key
/// one side does not list is unset there, with no readers.
pub fn diff(before: &Keys, after: &Keys, sessions: &[Session]) -> Vec<Change> {
    let names: BTreeSet<&String> = before.keys.keys().chain(after.keys.keys()).collect();
    let unset = KeyState::default();
    let mut changes = Vec::new();
    for name in names {
        for session in sessions {
            let side = |keys: &Keys| -> KeyState {
                keys.keys
                    .get(name)
                    .and_then(|s| s.get(session))
                    .cloned()
                    .unwrap_or_else(|| unset.clone())
            };
            let (a, b) = (side(before), side(after));
            let change = |kind, before, after| {
                Change::new(CompareArea::Keys, kind, name.as_str(), before, after)
                    .in_session(*session)
            };
            // The origin counts only for a value that stayed.
            if a.value != b.value {
                changes.push(change("value", text(&a.value), text(&b.value)));
            }
            if a.value == b.value && a.origin != b.origin {
                changes.push(change("origin", origin(&a), origin(&b)));
            }
            if a.readers != b.readers {
                changes.push(change("readers", readers(&a), readers(&b)));
            }
        }
    }
    for session in sessions {
        let (a, b) = (before.looks.get(session), after.looks.get(session));
        if a != b {
            changes.push(
                Change::new(CompareArea::Keys, "look", "look", look(a), look(b))
                    .in_session(*session),
            );
        }
    }
    changes
}
