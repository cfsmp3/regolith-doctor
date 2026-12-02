//! GSettings read from files, offline, the way GLib and dconf read them.
//!
//! - **Schemas** come from the schema directories `<home>/.local/share/
//!   glib-2.0/schemas` (only with a home), `/usr/local/share/glib-2.0/
//!   schemas` and `/usr/share/glib-2.0/schemas`, in that order. A
//!   directory counts only when it holds `gschemas.compiled`, but what it
//!   contributes is read from its sources, so every value can be traced to
//!   a file and a line: the schema files (`*.gschema.xml`) and the enum
//!   files (`*.enums.xml`, read first). The first directory that defines a
//!   schema id defines all of it ([`schema`]).
//! - **Override files** (`*.gschema.override`, in the byte order of their
//!   names) give each schema of their own directory per-desktop defaults
//!   ([`keyfile`]). A value that does not fit its key is left out.
//! - **dconf databases** are stacked by the profile, with locks
//!   ([`dconf`]).
//! - **Sessions** give the desktop list that picks override sections
//!   ([`session`]).
//!
//! [`Settings::resolve`] gives the value of a key in a session and where
//! it came from: the profile's databases (honouring locks; a value that
//! does not fit the key is set aside and the key falls back to the
//! defaults, not to a lower database), then the session's override value
//! (its desktop sections in desktop-list order, then the generic section),
//! then the schema default.

pub mod dconf;
pub mod keyfile;
pub mod schema;
pub mod session;

use std::collections::{BTreeMap, BTreeSet};

use crate::gvariant::{self, Value};
use crate::rootfs::{FileKind, FsError, RootFs};

pub use dconf::{Database, DatabaseKind, Profile};
pub use schema::{Key, KeyKind, Rejection, Schema};
pub use session::{SessionInfo, sessions};

/// The schema directories after the home's, in order.
pub const SYSTEM_SCHEMA_DIRS: [&str; 2] = [
    "/usr/local/share/glib-2.0/schemas",
    "/usr/share/glib-2.0/schemas",
];

/// One accepted value of an override file.
#[derive(Debug, Clone, PartialEq)]
pub struct OverrideValue {
    /// The override file, as a path inside the root.
    pub file: String,
    /// The schema directory the file is in.
    pub dir: String,
    /// The schema id.
    pub schema: String,
    /// The section's desktop; `None` for the generic section.
    pub desktop: Option<String>,
    /// The key.
    pub key: String,
    /// The value.
    pub value: Value,
    /// The line of the `key=` line.
    pub line: u32,
}

/// Where an effective value comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Origin {
    /// The user's writable database.
    User {
        /// The database file.
        path: String,
    },
    /// Another database of the profile.
    Database {
        /// The database file.
        path: String,
        /// Whether the key is locked.
        locked: bool,
    },
    /// An override file.
    Override {
        /// The override file.
        path: String,
        /// The `key=` line.
        line: u32,
        /// The section's desktop; `None` for the generic section.
        desktop: Option<String>,
    },
    /// The schema's default.
    Default {
        /// The schema file.
        path: String,
        /// The line of the `<default>` start tag.
        line: u32,
    },
}

impl Origin {
    /// The file the value is in.
    pub fn path(&self) -> &str {
        match self {
            Origin::User { path }
            | Origin::Database { path, .. }
            | Origin::Override { path, .. }
            | Origin::Default { path, .. } => path,
        }
    }

    /// The line, for override and schema files.
    pub fn line(&self) -> Option<u32> {
        match self {
            Origin::Override { line, .. } | Origin::Default { line, .. } => Some(*line),
            Origin::User { .. } | Origin::Database { .. } => None,
        }
    }
}

/// Why a database value was passed over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IgnoreReason {
    /// It does not fit the key.
    Invalid(Rejection),
    /// A lower database locks the key.
    Locked,
}

impl IgnoreReason {
    /// `type`, `range`, `choices` or `locked`.
    pub fn as_str(self) -> &'static str {
        match self {
            IgnoreReason::Invalid(r) => r.as_str(),
            IgnoreReason::Locked => "locked",
        }
    }
}

/// A database value that did not count.
#[derive(Debug, Clone, PartialEq)]
pub struct Ignored {
    /// The database file.
    pub path: String,
    /// The value it holds.
    pub value: Value,
    /// Why it did not count.
    pub reason: IgnoreReason,
}

/// The effective value of one key in one session.
#[derive(Debug, Clone, PartialEq)]
pub struct Resolved {
    /// The value.
    pub value: Value,
    /// Where it comes from.
    pub origin: Origin,
    /// Database values passed over, highest priority first.
    pub ignored: Vec<Ignored>,
    /// Whether a database locks the key, so the user cannot change it.
    pub locked: bool,
}

/// Which layers take part in a resolution.
#[derive(Clone, Copy)]
pub struct Layers<'a> {
    /// Whether the profile's databases count.
    pub databases: bool,
    /// Whether the user's writable database counts.
    pub user: bool,
    /// Which override values count.
    pub overrides: &'a dyn Fn(&OverrideValue) -> bool,
}

impl Default for Layers<'_> {
    fn default() -> Self {
        Layers {
            databases: true,
            user: true,
            overrides: &|_| true,
        }
    }
}

/// Every schema, override value and database of a system.
#[derive(Debug, Clone)]
pub struct Settings {
    /// The schemas by id, each from the first directory that defines it.
    pub schemas: BTreeMap<String, Schema>,
    /// The schema directories used (those with `gschemas.compiled`).
    pub dirs: Vec<String>,
    /// Accepted override values, in the order the files apply.
    pub overrides: Vec<OverrideValue>,
    /// The dconf profile.
    pub profile: Profile,
}

impl Settings {
    /// Reads everything from the root. `home` is the home directory as a
    /// path inside the root, if there is one.
    pub fn load(fs: &RootFs, home: Option<&str>) -> Result<Settings, FsError> {
        let mut dirs = Vec::new();
        if let Some(home) = home {
            dirs.push(format!(
                "{}/.local/share/glib-2.0/schemas",
                home.trim_end_matches('/')
            ));
        }
        dirs.extend(SYSTEM_SCHEMA_DIRS.iter().map(|d| (*d).to_owned()));
        let mut used = Vec::new();
        let mut schemas: BTreeMap<String, Schema> = BTreeMap::new();
        let mut overrides = Vec::new();
        for dir in dirs {
            if fs.kind(format!("{dir}/gschemas.compiled"))? != FileKind::File {
                continue;
            }
            let (found, values) = load_dir(fs, &dir)?;
            for schema in found {
                schemas.entry(schema.id.clone()).or_insert(schema);
            }
            overrides.extend(values);
            used.push(dir);
        }
        let profile = Profile::load(fs, home)?;
        Ok(Settings {
            schemas,
            dirs: used,
            overrides,
            profile,
        })
    }

    /// A schema by id.
    pub fn schema(&self, id: &str) -> Option<&Schema> {
        self.schemas.get(id)
    }

    /// A key of a schema.
    pub fn key(&self, schema: &str, key: &str) -> Option<(&Schema, &Key)> {
        let schema = self.schemas.get(schema)?;
        Some((schema, schema.keys.get(key)?))
    }

    /// The override values that apply to a schema: those of its own
    /// directory, in file order.
    pub fn overrides_of<'s>(
        &'s self,
        schema: &'s Schema,
    ) -> impl Iterator<Item = &'s OverrideValue> {
        self.overrides
            .iter()
            .filter(move |o| o.schema == schema.id && o.dir == schema.dir)
    }

    /// The effective value of `key` of `schema` at `path` (the schema's
    /// own path, or the path a relocatable schema is used at) in a
    /// session with the desktop list `desktops`.
    pub fn resolve(&self, schema: &Schema, path: &str, key: &Key, desktops: &[String]) -> Resolved {
        self.resolve_with(schema, path, key, desktops, Layers::default())
    }

    /// [`Settings::resolve`] with only some layers.
    pub fn resolve_with(
        &self,
        schema: &Schema,
        path: &str,
        key: &Key,
        desktops: &[String],
        layers: Layers<'_>,
    ) -> Resolved {
        let full = format!("{path}{}", key.name);
        let mut ignored = Vec::new();
        let level = self.profile.lock_level(&full);
        if layers.databases {
            for db in &self.profile.databases[..level] {
                if let (Some(path), Some(value)) = (&db.path, db.value(&full)) {
                    ignored.push(Ignored {
                        path: path.clone(),
                        value,
                        reason: IgnoreReason::Locked,
                    });
                }
            }
            for (index, db) in self.profile.databases.iter().enumerate().skip(level) {
                if index == 0 && !layers.user && self.profile.first_writable() {
                    continue;
                }
                let Some(value) = db.value(&full) else {
                    continue;
                };
                let path = db.path.clone().unwrap_or_default();
                match key.accept(&value) {
                    Ok(value) => {
                        let origin = if index == 0 && self.profile.user_database().is_some() {
                            Origin::User { path }
                        } else {
                            Origin::Database {
                                path,
                                locked: level > 0,
                            }
                        };
                        return Resolved {
                            value,
                            origin,
                            ignored,
                            locked: level > 0,
                        };
                    }
                    Err(rejection) => {
                        ignored.push(Ignored {
                            path,
                            value,
                            reason: IgnoreReason::Invalid(rejection),
                        });
                        break;
                    }
                }
            }
        }
        let (value, origin) = self.default_value(schema, key, desktops, layers.overrides);
        Resolved {
            value,
            origin,
            ignored,
            locked: level > 0,
        }
    }

    /// The value a key has before any database: the session's override
    /// value among those `keep` accepts, else the schema default.
    pub fn default_value(
        &self,
        schema: &Schema,
        key: &Key,
        desktops: &[String],
        keep: &dyn Fn(&OverrideValue) -> bool,
    ) -> (Value, Origin) {
        let last = |desktop: Option<&str>| {
            self.overrides_of(schema)
                .filter(|o| o.key == key.name && o.desktop.as_deref() == desktop && keep(o))
                .last()
        };
        let found = desktops
            .iter()
            .find_map(|d| last(Some(d.as_str())))
            .or_else(|| last(None));
        match found {
            Some(o) => (
                o.value.clone(),
                Origin::Override {
                    path: o.file.clone(),
                    line: o.line,
                    desktop: o.desktop.clone(),
                },
            ),
            None => (
                key.default.clone(),
                Origin::Default {
                    path: schema.file.clone(),
                    line: key.default_line,
                },
            ),
        }
    }

    /// The raw value the user's writable database holds for a key path,
    /// valid or not.
    pub fn user_value(&self, full_path: &str) -> Option<Value> {
        self.profile.user_database()?.value(full_path)
    }
}

/// Reads the schema files and override files of one directory.
fn load_dir(fs: &RootFs, dir: &str) -> Result<(Vec<Schema>, Vec<OverrideValue>), FsError> {
    let names = fs.read_dir(dir)?;
    let mut enums = schema::Enums::new();
    let mut taken = BTreeSet::new();
    let mut schemas: Vec<Schema> = Vec::new();
    // As the compiler does: `*.enums.xml` files first, then the schema
    // files, each group in the byte order of the names.
    let mut sources: Vec<&String> = names
        .iter()
        .filter(|n| n.ends_with(".gschema.xml") || n.ends_with(".enums.xml"))
        .collect();
    sources.sort_by_key(|n| (!n.ends_with(".enums.xml"), n.as_str()));
    for name in sources {
        let file = format!("{dir}/{name}");
        let Some(text) = fs.read_to_string(&file)? else {
            continue;
        };
        if let Ok(found) = schema::parse_file(&text, &file, dir, &mut enums, &taken) {
            taken.extend(found.iter().map(|s| s.id.clone()));
            schemas.extend(found);
        }
    }
    let mut values = Vec::new();
    for name in names.iter().filter(|n| n.ends_with(".gschema.override")) {
        let file = format!("{dir}/{name}");
        let Some(text) = fs.read_to_string(&file)? else {
            continue;
        };
        let Some(groups) = keyfile::parse(&text) else {
            continue;
        };
        for (group, entries) in groups {
            let (id, desktop) = match group.split_once(':') {
                Some((id, desktop)) => (id, Some(desktop.to_owned())),
                None => (group.as_str(), None),
            };
            let Some(schema) = schemas.iter().find(|s| s.id == id) else {
                continue;
            };
            for (name, entry) in entries {
                if keyfile::is_localized(&name) {
                    continue;
                }
                let Some(key) = schema.keys.get(&name) else {
                    continue;
                };
                // The compiler refuses per-desktop values for a key whose
                // default is translated.
                if key.localized && desktop.is_some() {
                    continue;
                }
                let Ok(value) = gvariant::parse(&entry.value, &key.ty) else {
                    continue;
                };
                if key.check_strict(&value).is_err() {
                    continue;
                }
                values.push(OverrideValue {
                    file: file.clone(),
                    dir: dir.to_owned(),
                    schema: id.to_owned(),
                    desktop: desktop.clone(),
                    key: name,
                    value,
                    line: entry.line,
                });
            }
        }
    }
    Ok((schemas, values))
}

/// Whether `path` is a valid path for a relocatable schema: absolute,
/// ending in `/`, without `//`.
pub fn is_valid_path(path: &str) -> bool {
    path.starts_with('/') && path.ends_with('/') && !path.contains("//")
}

#[cfg(test)]
mod tests;
