//! The `settings` command: the effective value of GSettings keys in each
//! session, with the layer each value comes from. It reads files only and
//! writes nothing.

use std::collections::BTreeMap;

use doctor_core::gsettings::{self, Ignored, Origin, Resolved, Schema, SessionInfo, Settings};
use doctor_core::{ExitStatus, RootFs, Session};
use serde::Serialize;

use crate::Failure;
use crate::cli::{Global, SessionArg};

/// Version of the `settings --json` document.
const SCHEMA_VERSION: u32 = 1;

#[derive(Serialize)]
struct SessionDoc<'a> {
    desktops: &'a [String],
    databases: Vec<&'a str>,
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
enum OriginDoc<'a> {
    User {
        path: &'a str,
    },
    Database {
        path: &'a str,
        locked: bool,
    },
    Override {
        path: &'a str,
        line: u32,
        desktop: Option<&'a str>,
    },
    Default {
        path: &'a str,
        line: u32,
    },
}

impl<'a> From<&'a Origin> for OriginDoc<'a> {
    fn from(origin: &'a Origin) -> Self {
        match origin {
            Origin::User { path } => OriginDoc::User { path },
            Origin::Database { path, locked } => OriginDoc::Database {
                path,
                locked: *locked,
            },
            Origin::Override {
                path,
                line,
                desktop,
            } => OriginDoc::Override {
                path,
                line: *line,
                desktop: desktop.as_deref(),
            },
            Origin::Default { path, line } => OriginDoc::Default { path, line: *line },
        }
    }
}

#[derive(Serialize)]
struct IgnoredDoc<'a> {
    path: &'a str,
    value: String,
    reason: &'static str,
}

impl<'a> From<&'a Ignored> for IgnoredDoc<'a> {
    fn from(ignored: &'a Ignored) -> Self {
        IgnoredDoc {
            path: &ignored.path,
            value: ignored.value.print(),
            reason: ignored.reason.as_str(),
        }
    }
}

#[derive(Serialize)]
struct CellDoc<'a> {
    value: String,
    origin: OriginDoc<'a>,
    ignored: Vec<IgnoredDoc<'a>>,
}

impl<'a> From<&'a Resolved> for CellDoc<'a> {
    fn from(resolved: &'a Resolved) -> Self {
        CellDoc {
            value: resolved.value.print(),
            origin: (&resolved.origin).into(),
            ignored: resolved.ignored.iter().map(IgnoredDoc::from).collect(),
        }
    }
}

/// One key at one path, resolved in the selected sessions.
struct Row<'a> {
    schema: &'a Schema,
    path: String,
    key: &'a str,
    ty: &'a str,
    cells: Vec<(Session, Resolved)>,
}

#[derive(Serialize)]
struct RowDoc<'a> {
    schema: &'a str,
    path: &'a str,
    key: &'a str,
    #[serde(rename = "type")]
    ty: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    i3: Option<CellDoc<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    sway: Option<CellDoc<'a>>,
}

#[derive(Serialize)]
struct Document<'a> {
    schema_version: u32,
    sessions: BTreeMap<&'static str, SessionDoc<'a>>,
    settings: Vec<RowDoc<'a>>,
}

fn session_word(session: Session) -> &'static str {
    match session {
        Session::I3 => "i3",
        Session::Sway => "sway",
        Session::Gnome => "gnome",
    }
}

/// A schema, the path its keys are read at, and the keys to show.
type Selection<'s> = (&'s Schema, String, Vec<&'s str>);

/// Picks the schemas and keys to show, or the usage error that stops the
/// command.
fn select<'s>(
    model: &'s Settings,
    schema: Option<&str>,
    key: Option<&str>,
) -> Result<Vec<Selection<'s>>, String> {
    let Some(text) = schema else {
        return Ok(model
            .schemas
            .values()
            .filter_map(|s| {
                let path = s.path.clone()?;
                Some((s, path, s.keys.keys().map(String::as_str).collect()))
            })
            .collect());
    };
    let (id, path) = match text.split_once(':') {
        Some((id, path)) => (id, Some(path)),
        None => (text, None),
    };
    let found = model
        .schema(id)
        .ok_or_else(|| format!("no such schema: {id}"))?;
    let path = match (&found.path, path) {
        (Some(fixed), None) => fixed.clone(),
        (Some(_), Some(_)) => {
            return Err(format!(
                "schema {id} is not relocatable; give it without a path"
            ));
        }
        (None, None) => return Err(format!("schema {id} is relocatable; give it as {id}:PATH")),
        (None, Some(path)) if gsettings::is_valid_path(path) => path.to_owned(),
        (None, Some(path)) => {
            return Err(format!(
                "{path} is not a valid path: it must start and end with '/' and hold no '//'"
            ));
        }
    };
    let keys = match key {
        Some(name) => {
            let (name, _) = found
                .keys
                .get_key_value(name)
                .ok_or_else(|| format!("no such key in {id}: {name}"))?;
            vec![name.as_str()]
        }
        None => found.keys.keys().map(String::as_str).collect(),
    };
    Ok(vec![(found, path, keys)])
}

pub fn settings(
    global: &Global,
    session: SessionArg,
    schema: Option<&str>,
    key: Option<&str>,
) -> Result<ExitStatus, Failure> {
    let fs = RootFs::new(&global.root).map_err(|e| Failure::Error(e.to_string()))?;
    let home = crate::home(global).map(|h| h.to_string_lossy().into_owned());
    let model = Settings::load(&fs, home.as_deref()).map_err(|e| Failure::Error(e.to_string()))?;
    let infos = gsettings::sessions(&fs).map_err(|e| Failure::Error(e.to_string()))?;
    let selected: Vec<&SessionInfo> = infos
        .iter()
        .filter(|i| session.session().is_none_or(|s| s == i.session))
        .collect();
    let chosen = select(&model, schema, key).map_err(Failure::Error)?;
    let mut rows = Vec::new();
    for (schema, path, keys) in chosen {
        for name in keys {
            let key = &schema.keys[name];
            let cells = selected
                .iter()
                .map(|info| {
                    (
                        info.session,
                        model.resolve(schema, &path, key, &info.desktops),
                    )
                })
                .collect();
            rows.push(Row {
                schema,
                path: path.clone(),
                key: name,
                ty: key.ty.as_str(),
                cells,
            });
        }
    }
    rows.sort_by(|a, b| (&a.schema.id, &a.path, a.key).cmp(&(&b.schema.id, &b.path, b.key)));
    let databases: Vec<&str> = model
        .profile
        .databases
        .iter()
        .filter_map(|db| db.path.as_deref())
        .collect();
    if global.json {
        let doc = Document {
            schema_version: SCHEMA_VERSION,
            sessions: selected
                .iter()
                .map(|info| {
                    (
                        session_word(info.session),
                        SessionDoc {
                            desktops: &info.desktops,
                            databases: databases.clone(),
                        },
                    )
                })
                .collect(),
            settings: rows
                .iter()
                .map(|row| {
                    let cell = |s: Session| {
                        row.cells
                            .iter()
                            .find(|(session, _)| *session == s)
                            .map(|(_, r)| CellDoc::from(r))
                    };
                    RowDoc {
                        schema: &row.schema.id,
                        path: &row.path,
                        key: row.key,
                        ty: row.ty,
                        i3: cell(Session::I3),
                        sway: cell(Session::Sway),
                    }
                })
                .collect(),
        };
        crate::print_json(&doc)?;
    } else {
        print_text(&rows);
    }
    Ok(ExitStatus::Clean)
}

fn describe(origin: &Origin) -> String {
    match origin {
        Origin::User { path } => format!("the user's database {path}"),
        Origin::Database { path, locked } => {
            if *locked {
                format!("the database {path}, which locks it")
            } else {
                format!("the database {path}")
            }
        }
        Origin::Override {
            path,
            line,
            desktop: Some(desktop),
        } => format!("{path}:{line} (desktop {desktop})"),
        Origin::Override { path, line, .. } => format!("{path}:{line}"),
        Origin::Default { path, line } => format!("the schema default, {path}:{line}"),
    }
}

fn print_text(rows: &[Row<'_>]) {
    for row in rows {
        let schema = match &row.schema.path {
            Some(_) => row.schema.id.clone(),
            None => format!("{}:{}", row.schema.id, row.path),
        };
        for (session, resolved) in &row.cells {
            println!(
                "{schema} {} [{}] = {}  from {}",
                row.key,
                session_word(*session),
                resolved.value.print(),
                describe(&resolved.origin)
            );
            for ignored in &resolved.ignored {
                println!(
                    "  ignored {} in {} ({})",
                    ignored.value.print(),
                    ignored.path,
                    ignored.reason.as_str()
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sessions_are_named_as_in_the_document() {
        let words: Vec<&str> = [Session::I3, Session::Sway, Session::Gnome]
            .into_iter()
            .map(session_word)
            .collect();
        assert_eq!(words, ["i3", "sway", "gnome"]);
    }
}
