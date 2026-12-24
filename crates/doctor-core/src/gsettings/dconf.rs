//! The dconf profile and the databases it stacks.
//!
//! The profile is `/etc/dconf/profile/user`, else
//! `/usr/local/share/dconf/profile/user`, else
//! `/usr/share/dconf/profile/user`, else the single line `user-db:user`.
//! Each line is stripped of blanks and of a `#` comment; empty lines are
//! skipped, and so are lines dconf does not understand and `service-db:`
//! lines. The databases keep their places in the stack even when their
//! file is missing or is not a database, because only the first place
//! is writable and locks in the first place never count.

use std::collections::HashSet;

use crate::gvariant::Value;
use crate::gvdb::Table;
use crate::rootfs::{FsError, RootFs};

/// Where the profile is looked for, in order.
pub const PROFILE_PATHS: [&str; 3] = [
    "/etc/dconf/profile/user",
    "/usr/local/share/dconf/profile/user",
    "/usr/share/dconf/profile/user",
];

/// The kind of a profile line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DatabaseKind {
    /// `user-db:NAME`: `<home>/.config/dconf/NAME`.
    User,
    /// `system-db:NAME`: `/etc/dconf/db/NAME`.
    System,
    /// `file-db:PATH`.
    File,
}

/// One database of the profile.
#[derive(Debug, Clone)]
pub struct Database {
    /// What the profile line says it is.
    pub kind: DatabaseKind,
    /// The file, as a path inside the root; `None` for a user database
    /// when there is no home, or a `file-db` path that is not absolute.
    pub path: Option<String>,
    bytes: Option<Vec<u8>>,
}

impl Database {
    fn table(&self) -> Option<Table<'_>> {
        self.bytes.as_deref().and_then(Table::open)
    }

    /// The value the database holds for a key path.
    pub fn value(&self, key: &str) -> Option<Value> {
        self.table()?.value(key)
    }

    /// Whether the database locks a key path.
    pub fn locks(&self, key: &str) -> bool {
        self.table()
            .and_then(|t| t.table(".locks"))
            .is_some_and(|locks| locks.has_value(key))
    }
}

/// The profile: the databases in stacking order, the user's side first.
#[derive(Debug, Clone)]
pub struct Profile {
    /// The profile file used; `None` for the built-in profile.
    pub file: Option<String>,
    /// The databases, highest priority first.
    pub databases: Vec<Database>,
}

impl Profile {
    /// Reads the profile and its databases. `home` is the home directory
    /// inside the root, if there is one.
    pub fn load(fs: &RootFs, home: Option<&str>) -> Result<Profile, FsError> {
        let mut file = None;
        let mut text = String::from("user-db:user\n");
        for path in PROFILE_PATHS {
            if let Some(found) = fs.read_to_string(path)? {
                file = Some(path.to_owned());
                text = found;
                break;
            }
        }
        let mut databases = Vec::new();
        for line in text.lines() {
            let line = line
                .split('#')
                .next()
                .unwrap_or_default()
                .trim_matches(|c: char| c.is_ascii_whitespace());
            let Some((kind, name)) = line.split_once(':') else {
                continue;
            };
            if name.is_empty() {
                continue;
            }
            let (kind, path) = match kind {
                "user-db" => (
                    DatabaseKind::User,
                    home.map(|h| format!("{}/.config/dconf/{name}", h.trim_end_matches('/'))),
                ),
                "system-db" => (DatabaseKind::System, Some(format!("/etc/dconf/db/{name}"))),
                "file-db" => (
                    DatabaseKind::File,
                    name.starts_with('/').then(|| name.to_owned()),
                ),
                _ => continue,
            };
            let bytes = match &path {
                Some(path) => fs.read_configured(path)?,
                None => None,
            };
            databases.push(Database { kind, path, bytes });
        }
        Ok(Profile { file, databases })
    }

    /// The user's writable database: a `user-db` in the first place, when
    /// there is a home.
    pub fn user_database(&self) -> Option<&Database> {
        self.databases
            .first()
            .filter(|db| db.kind == DatabaseKind::User && db.path.is_some())
    }

    /// Immediate names under a directory across the database stack.
    pub fn children(&self, directory: &str) -> Vec<String> {
        let mut seen = HashSet::new();
        self.databases
            .iter()
            .filter_map(Database::table)
            .flat_map(|table| table.children(directory))
            .filter(|name| seen.insert(name.clone()))
            .collect()
    }

    /// The place of the furthest database (other than the first) that
    /// locks `key`; 0 when none does.
    pub fn lock_level(&self, key: &str) -> usize {
        (1..self.databases.len())
            .rev()
            .find(|&i| self.databases[i].locks(key))
            .unwrap_or(0)
    }

    /// Whether the first place is writable: a `user-db` there.
    pub fn first_writable(&self) -> bool {
        self.databases
            .first()
            .is_some_and(|db| db.kind == DatabaseKind::User)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{TempTree, gvdb, variant};

    #[test]
    fn enumerates_only_the_profile_databases_loaded_by_resolution() {
        let tree = TempTree::new();
        tree.file(
            PROFILE_PATHS[0],
            "user-db:settings\nservice-db:ignored\nsystem-db:local\nfile-db:relative\ninvalid\nfile-db:/db/custom\n",
        );
        for (file, key) in [
            (
                "/fixture/user/.config/dconf/settings",
                "/devices/user/value",
            ),
            ("/etc/dconf/db/local", "/devices/system/value"),
            ("/db/custom", "/devices/file/value"),
            ("/relative", "/devices/ignored/value"),
        ] {
            tree.file(file, gvdb(&[(key, variant(&Value::Bool(true)))], &[]));
        }
        let fs = RootFs::new(tree.root()).unwrap();
        let profile = Profile::load(&fs, Some("/fixture/user")).unwrap();
        assert_eq!(profile.children("/devices/"), ["user/", "system/", "file/"]);
        let profile = Profile::load(&fs, None).unwrap();
        assert_eq!(profile.children("/devices/"), ["system/", "file/"]);
    }
}
