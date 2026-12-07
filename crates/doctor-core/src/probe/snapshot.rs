//! The snapshot document: every probe's answer in `DIR/snapshot.json`.
//!
//! [`save`] writes it for `snapshot save`; [`load`] reads it back for
//! `--snapshot`. A probe the document does not list is unavailable to the
//! replay. The reader is lenient about what it can do without (a missing
//! `session` is `null`, a missing `probes` is empty, a missing `error` or
//! `data` is `null`) and strict about the rest: an unknown schema
//! version, a session other than `i3` or `sway`, a `socket` or
//! `recorded_at` that is neither a string nor `null`, or a probe whose
//! status is not one of the four words makes the document unusable.

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use serde_json::Value;

use super::{Answer, Recording, Status};
use crate::finding::Session;

/// Version of the snapshot document. Bump it on any incompatible change.
pub const SCHEMA_VERSION: u32 = 1;

/// The document's file name inside the snapshot directory.
pub const FILE_NAME: &str = "snapshot.json";

/// The mode of the snapshot directory when the doctor creates it.
pub const DIR_MODE: u32 = 0o700;

/// The mode of directories made above it.
pub const PARENT_MODE: u32 = 0o755;

/// The mode of the document.
pub const FILE_MODE: u32 = 0o600;

/// Why a snapshot cannot be read or written.
#[derive(Debug, thiserror::Error)]
pub enum SnapshotError {
    /// The directory is not one the doctor may record into; nothing was
    /// written.
    #[error("{0}")]
    Refused(String),
    /// The document cannot be read or is not a snapshot.
    #[error("{0}")]
    Invalid(String),
    /// Writing failed; the document was not written.
    #[error("{0}")]
    Write(String),
}

/// Reads `DIR/snapshot.json`.
pub fn load(dir: &Path) -> Result<Recording, SnapshotError> {
    load_document(dir).map(|(_, recording)| recording)
}

/// Reads `DIR/snapshot.json`, giving the document as written and the
/// recording it holds.
pub fn load_document(dir: &Path) -> Result<(Value, Recording), SnapshotError> {
    let path = dir.join(FILE_NAME);
    let bytes = fs::read(&path)
        .map_err(|e| SnapshotError::Invalid(format!("cannot read {}: {e}", path.display())))?;
    let doc: Value = serde_json::from_slice(&bytes).map_err(|e| {
        SnapshotError::Invalid(format!("{} is not valid JSON: {e}", path.display()))
    })?;
    let recording =
        parse(&doc).map_err(|why| SnapshotError::Invalid(format!("{}: {why}", path.display())))?;
    Ok((doc, recording))
}

/// The recording a snapshot document holds.
pub fn parse(doc: &Value) -> Result<Recording, String> {
    let object = doc.as_object().ok_or("the document is not an object")?;
    match object.get("schema_version").and_then(Value::as_u64) {
        Some(v) if v == u64::from(SCHEMA_VERSION) => {}
        Some(v) => return Err(format!("unknown schema_version {v}")),
        None => return Err("schema_version is missing".to_owned()),
    }
    let session = match object.get("session") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if s == "i3" => Some(Session::I3),
        Some(Value::String(s)) if s == "sway" => Some(Session::Sway),
        Some(other) => return Err(format!("session {other} is not i3, sway or null")),
    };
    let socket = match object.get("socket") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.clone()),
        Some(other) => return Err(format!("socket {other} is not a string")),
    };
    let recorded_at = match object.get("recorded_at") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.clone()),
        Some(other) => return Err(format!("recorded_at {other} is not a string")),
    };
    let mut probes = BTreeMap::new();
    match object.get("probes") {
        None | Some(Value::Null) => {}
        Some(Value::Object(map)) => {
            for (name, entry) in map {
                let answer = answer(entry).map_err(|why| format!("probe {name}: {why}"))?;
                probes.insert(name.clone(), answer);
            }
        }
        Some(_) => return Err("probes is not an object".to_owned()),
    }
    Ok(Recording {
        session,
        socket,
        recorded_at,
        probes,
    })
}

/// One probe entry. Only an error carries its text and only an answer
/// its data.
fn answer(entry: &Value) -> Result<Answer, String> {
    let object = entry.as_object().ok_or("not an object")?;
    let status = match object.get("status").and_then(Value::as_str) {
        Some("ok") => Status::Ok,
        Some("unavailable") => Status::Unavailable,
        Some("timeout") => Status::Timeout,
        Some("error") => Status::Error,
        Some(other) => return Err(format!("unknown status {other:?}")),
        None => return Err("status is missing".to_owned()),
    };
    let error = match object.get("error") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.clone()),
        Some(_) => return Err("error is not a string".to_owned()),
    };
    Ok(match status {
        Status::Ok => Answer::ok(object.get("data").cloned().unwrap_or(Value::Null)),
        Status::Error => Answer::error(error.unwrap_or_default()),
        Status::Timeout => Answer::timeout(),
        Status::Unavailable => Answer::unavailable(),
    })
}

/// Writes `document` as `DIR/snapshot.json`.
///
/// `DIR` must not exist, or be an empty directory (not a link to one). A
/// missing `DIR` is made with mode [`DIR_MODE`], and the directories
/// missing above it with [`PARENT_MODE`]. The document is written to a
/// new file in `DIR` with mode [`FILE_MODE`], then renamed into place.
pub fn save(dir: &Path, document: &Value) -> Result<PathBuf, SnapshotError> {
    let refused = |why: String| SnapshotError::Refused(format!("{}: {why}", dir.display()));
    match fs::symlink_metadata(dir) {
        Ok(meta) if meta.is_dir() => {
            let mut entries = fs::read_dir(dir).map_err(|e| refused(e.to_string()))?;
            if entries.next().is_some() {
                return Err(refused("the directory is not empty".to_owned()));
            }
        }
        Ok(meta) if meta.file_type().is_symlink() => {
            return Err(refused("is a symbolic link".to_owned()));
        }
        Ok(_) => return Err(refused("exists and is not a directory".to_owned())),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            make_dirs(dir).map_err(|e| refused(e.to_string()))?;
        }
        Err(e) => return Err(refused(e.to_string())),
    }
    // The pretty form of a JSON value, which cannot fail to serialise.
    let mut text = format!("{document:#}").into_bytes();
    text.push(b'\n');
    let target = dir.join(FILE_NAME);
    let temporary = dir.join(format!(".{FILE_NAME}.{}", std::process::id()));
    let written = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(FILE_MODE)
        .open(&temporary)
        .and_then(|mut file| {
            // The mode given at creation is narrowed by the umask; set it.
            file.set_permissions(fs::Permissions::from_mode(FILE_MODE))?;
            file.write_all(&text)?;
            file.sync_all()
        })
        .and_then(|()| fs::rename(&temporary, &target));
    if let Err(e) = written {
        let _ = fs::remove_file(&temporary);
        return Err(SnapshotError::Write(format!(
            "cannot write {}: {e}",
            target.display()
        )));
    }
    Ok(target)
}

/// Makes `dir` and the directories missing above it, outermost first,
/// each with its mode set explicitly so the umask does not narrow it.
fn make_dirs(dir: &Path) -> io::Result<()> {
    let mut missing = Vec::new();
    let mut at = Some(dir);
    while let Some(path) = at {
        if path.as_os_str().is_empty() || fs::symlink_metadata(path).is_ok() {
            break;
        }
        missing.push(path);
        at = path.parent();
    }
    for path in missing.iter().rev() {
        fs::create_dir(path)?;
        let mode = if *path == dir { DIR_MODE } else { PARENT_MODE };
        fs::set_permissions(path, fs::Permissions::from_mode(mode))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::os::unix::fs::MetadataExt;

    fn mode(path: &Path) -> u32 {
        fs::symlink_metadata(path).unwrap().mode() & 0o7777
    }

    #[test]
    fn saves_with_the_stated_modes_and_loads_back() {
        let tree = crate::testutil::TempTree::new();
        let dir = tree.path("a/b/snap");
        let recording = Recording {
            session: Some(Session::I3),
            socket: Some("/run/user/1000/i3/ipc-socket.1".to_owned()),
            recorded_at: Some("2026-11-15T09:30:00Z".to_owned()),
            probes: BTreeMap::from([
                (super::super::WM_OUTPUTS.to_owned(), Answer::ok(json!([]))),
                (super::super::JOURNAL.to_owned(), Answer::error("line 2")),
            ]),
        };
        let path = save(&dir, &recording.to_json()).unwrap();
        assert_eq!(path, dir.join("snapshot.json"));
        assert_eq!(mode(&tree.path("a")), 0o755);
        assert_eq!(mode(&tree.path("a/b")), 0o755);
        assert_eq!(mode(&dir), 0o700);
        assert_eq!(mode(&path), 0o600);
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        assert_eq!(load(&dir).unwrap(), recording);
    }

    #[test]
    fn refuses_anything_but_a_new_or_empty_directory() {
        let tree = crate::testutil::TempTree::new();
        let empty = tree.path("empty");
        fs::create_dir(&empty).unwrap();
        fs::set_permissions(&empty, fs::Permissions::from_mode(0o750)).unwrap();
        save(&empty, &json!({"schema_version": 1})).unwrap();
        // An existing directory keeps its mode.
        assert_eq!(mode(&empty), 0o750);
        // Not empty any more.
        assert!(matches!(
            save(&empty, &json!({})),
            Err(SnapshotError::Refused(_))
        ));
        tree.file("/file", "x");
        assert!(matches!(
            save(&tree.path("file"), &json!({})),
            Err(SnapshotError::Refused(_))
        ));
        let other = tree.path("other");
        fs::create_dir(&other).unwrap();
        std::os::unix::fs::symlink(&other, tree.path("link")).unwrap();
        assert!(matches!(
            save(&tree.path("link"), &json!({})),
            Err(SnapshotError::Refused(_))
        ));
        assert_eq!(fs::read_dir(&other).unwrap().count(), 0);
    }

    #[test]
    fn reads_leniently_but_refuses_what_it_cannot_judge() {
        let minimal = parse(&json!({"schema_version": 1})).unwrap();
        assert_eq!(minimal.session, None);
        assert_eq!(minimal.recorded_at, None);
        assert!(minimal.probes.is_empty());
        let recorded = parse(&json!({
            "schema_version": 1,
            "session": "sway",
            "probes": {
                "wm.outputs": {"status": "ok", "data": [1]},
                "trawl.resources": {"status": "unavailable", "error": "no trawldb", "data": null},
                "bus.portal": {"status": "error", "error": "boom"}
            }
        }))
        .unwrap();
        assert_eq!(recorded.session, Some(Session::Sway));
        assert_eq!(recorded.probes["wm.outputs"].data(), Some(&json!([1])));
        // Only an error keeps its text.
        assert_eq!(recorded.probes["trawl.resources"].error, None);
        assert_eq!(recorded.probes["bus.portal"].error.as_deref(), Some("boom"));
        for bad in [
            json!([]),
            json!({}),
            json!({"schema_version": 2}),
            json!({"schema_version": "1"}),
            json!({"schema_version": 1, "session": "gnome"}),
            json!({"schema_version": 1, "recorded_at": 5}),
            json!({"schema_version": 1, "probes": []}),
            json!({"schema_version": 1, "probes": {"x": {"status": "fine"}}}),
            json!({"schema_version": 1, "probes": {"x": {}}}),
        ] {
            assert!(parse(&bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_missing_or_broken_document_is_invalid() {
        let tree = crate::testutil::TempTree::new();
        assert!(matches!(load(tree.root()), Err(SnapshotError::Invalid(_))));
        tree.file("/snapshot.json", "{not json");
        assert!(matches!(load(tree.root()), Err(SnapshotError::Invalid(_))));
    }

    #[test]
    fn a_socket_or_error_of_the_wrong_kind_is_refused_and_timeouts_are_read() {
        assert_eq!(
            parse(&json!({"schema_version": 1, "socket": 5})).unwrap_err(),
            "socket 5 is not a string"
        );
        assert_eq!(
            parse(&json!({"schema_version": 1, "probes": {"x": {"status": "ok", "error": 1}}}))
                .unwrap_err(),
            "probe x: error is not a string"
        );
        let recorded = parse(&json!({
            "schema_version": 1,
            "socket": "/run/user/1000/sway-ipc.sock",
            "probes": {"bus.portal": {"status": "timeout", "error": null}}
        }))
        .unwrap();
        assert_eq!(
            recorded.socket.as_deref(),
            Some("/run/user/1000/sway-ipc.sock")
        );
        assert_eq!(recorded.probes["bus.portal"], Answer::timeout());
    }

    #[test]
    fn the_document_is_written_pretty_with_a_final_newline() {
        let tree = crate::testutil::TempTree::new();
        let path = save(&tree.path("snap"), &json!({"a": [1, "b"]})).unwrap();
        assert_eq!(
            fs::read_to_string(path).unwrap(),
            "{\n  \"a\": [\n    1,\n    \"b\"\n  ]\n}\n"
        );
    }

    #[test]
    fn directories_that_cannot_be_read_made_or_written_fail() {
        let tree = crate::testutil::TempTree::new();
        let message = |result: Result<PathBuf, SnapshotError>| result.unwrap_err().to_string();
        // A directory that cannot be listed.
        let closed = tree.path("closed");
        fs::create_dir(&closed).unwrap();
        fs::set_permissions(&closed, fs::Permissions::from_mode(0o000)).unwrap();
        let why = message(save(&closed, &json!({})));
        fs::set_permissions(&closed, fs::Permissions::from_mode(0o700)).unwrap();
        assert!(
            why.starts_with(&format!("{}: Permission denied", closed.display())),
            "{why}"
        );
        // A directory that cannot be made in a read-only parent.
        let read_only = tree.path("ro");
        fs::create_dir(&read_only).unwrap();
        fs::set_permissions(&read_only, fs::Permissions::from_mode(0o555)).unwrap();
        let why = message(save(&read_only.join("snap"), &json!({})));
        assert!(
            why.ends_with("snap: Permission denied (os error 13)"),
            "{why}"
        );
        // An empty directory that cannot be written to.
        let why = message(save(&read_only, &json!({})));
        fs::set_permissions(&read_only, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(
            why,
            format!(
                "cannot write {}: Permission denied (os error 13)",
                read_only.join("snapshot.json").display()
            )
        );
        // A path below a file.
        tree.file("/file", "x");
        let why = message(save(&tree.path("file/snap"), &json!({})));
        assert!(
            why.ends_with("file/snap: Not a directory (os error 20)"),
            "{why}"
        );
    }
}
