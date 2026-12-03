//! The `keys` command: what each session's resources give a key, which
//! file and line set it, what it replaced, and who reads it.

use std::collections::{BTreeMap, BTreeSet};

use doctor_core::xres::catalogue::{self, Reader};
use doctor_core::xres::db::Definition;
use doctor_core::xres::session::{self, HomeFiles, LookChoice, Resolved};
use doctor_core::{ExitStatus, RootFs, Session};
use serde::Serialize;

use crate::Failure;
use crate::cli::{Global, SessionArg};

/// Version of the `keys --json` document.
const KEYS_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Serialize)]
struct Place {
    path: String,
    line: u32,
}

#[derive(Debug, Serialize)]
struct Overridden {
    path: String,
    line: u32,
    value: String,
}

#[derive(Debug, Serialize)]
struct ReaderDoc {
    path: String,
    line: u32,
    variable: String,
    default: String,
}

impl From<&Reader> for ReaderDoc {
    fn from(r: &Reader) -> Self {
        ReaderDoc {
            path: r.path.clone(),
            line: r.line,
            variable: r.variable.clone(),
            default: r.default.clone(),
        }
    }
}

/// One key in one session.
#[derive(Debug, Serialize)]
struct KeyResult {
    value: Option<String>,
    entry: Option<String>,
    origin: Option<Place>,
    overridden: Vec<Overridden>,
    uses_default: bool,
    readers: Vec<ReaderDoc>,
}

#[derive(Debug, Serialize)]
struct KeyDoc {
    key: String,
    sessions: BTreeMap<Session, KeyResult>,
    readers: BTreeMap<Session, Vec<ReaderDoc>>,
}

#[derive(Debug, Serialize)]
struct PassDoc {
    folder: Option<String>,
    source: &'static str,
    root: Option<String>,
}

#[derive(Debug, Serialize)]
struct LookDoc {
    folder: Option<String>,
    source: &'static str,
    root: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    passes: Option<Vec<PassDoc>>,
}

#[derive(Debug, Serialize)]
struct KeysDoc {
    schema_version: u32,
    sessions: Vec<Session>,
    look: BTreeMap<Session, LookDoc>,
    files: BTreeMap<Session, Vec<String>>,
    keys: Vec<KeyDoc>,
}

fn lossy(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn source(choice: &LookChoice) -> &'static str {
    if choice.from_setting {
        "setting"
    } else {
        "default"
    }
}

fn look_doc(resolved: &Resolved) -> LookDoc {
    let last = resolved.look();
    let passes = (resolved.session == Session::Sway).then(|| {
        resolved
            .looks
            .iter()
            .map(|c| PassDoc {
                folder: c.folder.clone(),
                source: source(c),
                root: c.root.clone(),
            })
            .collect()
    });
    LookDoc {
        folder: last.folder.clone(),
        source: source(last),
        root: last.root.clone(),
        passes,
    }
}

fn result(resolved: &Resolved, key: &[u8], readers: &[&Reader]) -> KeyResult {
    let entry = resolved.lookup(key);
    let def: Option<&Definition> = entry.map(|e| &e.definition);
    KeyResult {
        value: def.map(|d| lossy(&d.value)),
        entry: def.map(|d| lossy(&d.name)),
        origin: def.map(|d| Place {
            path: d.path.clone(),
            line: d.line,
        }),
        overridden: entry
            .map(|e| {
                e.overridden()
                    .into_iter()
                    .map(|d| Overridden {
                        path: d.path.clone(),
                        line: d.line,
                        value: lossy(&d.value),
                    })
                    .collect()
            })
            .unwrap_or_default(),
        uses_default: resolved.uses_default(key),
        readers: readers.iter().map(|r| ReaderDoc::from(*r)).collect(),
    }
}

pub fn keys(global: &Global, session: SessionArg, names: &[String]) -> Result<ExitStatus, Failure> {
    if let Some(bad) = names.iter().find(|n| n.contains(['*', '?'])) {
        return Err(Failure::Error(format!(
            "`{bad}` is a pattern; `keys` takes resource names without `*` or `?`"
        )));
    }
    let fs = RootFs::new(&global.root).map_err(|e| Failure::Error(e.to_string()))?;
    let home = crate::home(global)
        .as_deref()
        .and_then(|p| p.to_str())
        .map(HomeFiles::new);
    let sessions: Vec<Session> = match session.session() {
        Some(one) => vec![one],
        None => vec![Session::I3, Session::Sway],
    };
    let resolved: Vec<Resolved> = sessions
        .iter()
        .map(|s| session::resolve(&fs, home.as_ref(), *s))
        .collect();
    let catalogues: Vec<Vec<Reader>> = sessions
        .iter()
        .map(|s| catalogue::readers(&fs, home.as_ref(), *s))
        .collect();
    let listed: Vec<Vec<u8>> = if names.is_empty() {
        let mut all: BTreeSet<Vec<u8>> = BTreeSet::new();
        for r in &resolved {
            all.extend(r.db.entries().map(|e| e.definition.name.clone()));
        }
        for c in &catalogues {
            all.extend(c.iter().map(|r| r.key.as_bytes().to_vec()));
        }
        all.into_iter().collect()
    } else {
        names.iter().map(|n| n.as_bytes().to_vec()).collect()
    };
    let mut docs = Vec::new();
    for key in &listed {
        let mut results = BTreeMap::new();
        let mut readers_by_session = BTreeMap::new();
        for ((session, r), catalogue) in sessions.iter().zip(&resolved).zip(&catalogues) {
            let readers: Vec<&Reader> = catalogue
                .iter()
                .filter(|c| c.key.as_bytes() == key.as_slice())
                .collect();
            readers_by_session.insert(
                *session,
                readers.iter().map(|r| ReaderDoc::from(*r)).collect(),
            );
            results.insert(*session, result(r, key, &readers));
        }
        docs.push(KeyDoc {
            key: lossy(key),
            sessions: results,
            readers: readers_by_session,
        });
    }
    if global.json {
        let doc = KeysDoc {
            schema_version: KEYS_SCHEMA_VERSION,
            sessions: sessions.clone(),
            look: sessions
                .iter()
                .zip(&resolved)
                .map(|(s, r)| (*s, look_doc(r)))
                .collect(),
            files: sessions
                .iter()
                .zip(&resolved)
                .map(|(s, r)| (*s, r.merges.iter().map(|m| m.path.clone()).collect()))
                .collect(),
            keys: docs,
        };
        crate::print_json(&doc)?;
    } else {
        print_text(&docs);
    }
    Ok(ExitStatus::Clean)
}

fn print_text(docs: &[KeyDoc]) {
    for doc in docs {
        println!("{}", doc.key);
        for (session, r) in &doc.sessions {
            let default = r
                .readers
                .first()
                .map(|reader| {
                    format!(
                        "; default `{}` at {}:{}",
                        reader.default, reader.path, reader.line
                    )
                })
                .unwrap_or_default();
            match (&r.value, &r.origin) {
                (Some(value), Some(origin)) => {
                    let via = match &r.entry {
                        Some(entry) if *entry != doc.key => format!(", from `{entry}`"),
                        _ => String::new(),
                    };
                    let fallback = if r.uses_default {
                        format!(" (empty: the window manager uses its default{default})")
                    } else {
                        String::new()
                    };
                    println!(
                        "  [{session}] {value:?} at {}:{}{via}{fallback}",
                        origin.path, origin.line
                    );
                }
                _ => {
                    let readers = if r.readers.is_empty() {
                        String::new()
                    } else {
                        format!(" (the window manager uses its default{default})")
                    };
                    println!("  [{session}] unset{readers}");
                }
            }
        }
    }
}
