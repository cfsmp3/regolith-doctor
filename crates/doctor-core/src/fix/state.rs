//! The state directory inside the root: one directory per transaction,
//! holding its journal and the backups of the files it changed.
//!
//! The journal is rewritten whole (through a temporary file and a rename)
//! at every step that matters: before the first file is touched
//! (`applying`), when everything is written (`applied`), when an undo
//! starts and ends (`undoing`, `undone`) and after a rollback
//! (`rolled-back`). Its first line is the SHA-256 of the rest, so a damaged
//! journal is noticed. Rolling back needs no record of how far a run got:
//! a file whose digest is the one the transaction would leave was changed,
//! and gets its backup back.

use std::fs::{self, DirBuilder, File, OpenOptions, Permissions};
use std::io::{self, ErrorKind, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt, fchown};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use super::plan::{Action, Change, Owner};
use super::{FixError, Reason, STATE_DIR};
use crate::id::CheckId;
use crate::rootfs::RootFs;
use crate::sha256;

/// Where a transaction stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TxState {
    /// Files are being changed; a run that finds this rolls it back.
    Applying,
    /// Every change was written.
    Applied,
    /// The changes are being undone; a run that finds this rolls the undo
    /// back.
    Undoing,
    /// The changes were undone.
    Undone,
    /// A failure or an interruption was rolled back.
    RolledBack,
}

impl TxState {
    /// The state's word.
    pub fn as_str(self) -> &'static str {
        match self {
            TxState::Applying => "applying",
            TxState::Applied => "applied",
            TxState::Undoing => "undoing",
            TxState::Undone => "undone",
            TxState::RolledBack => "rolled-back",
        }
    }
}

/// A file's digest, size, owner, group and mode.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Snapshot {
    sha256: String,
    size: u64,
    mode: u32,
    uid: u32,
    gid: u32,
}

impl Snapshot {
    fn of(bytes: &[u8], owner: Owner) -> Self {
        Snapshot {
            sha256: sha256::hex(bytes),
            size: bytes.len() as u64,
            mode: owner.mode,
            uid: owner.uid,
            gid: owner.gid,
        }
    }

    fn owner(&self) -> Owner {
        Owner {
            mode: self.mode,
            uid: self.uid,
            gid: self.gid,
        }
    }
}

/// One file of a transaction.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Step {
    /// The file, as a path inside the root with every link resolved.
    path: String,
    action: Action,
    ids: Vec<CheckId>,
    /// The file before the transaction; its bytes are `backup/<index>`.
    before: Snapshot,
    /// SHA-256 of the bytes the transaction wrote; `None` when it removed
    /// the file.
    after_sha256: Option<String>,
    /// While an undo runs: the file as the transaction left it; its bytes
    /// are `undo/<index>`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    undo: Option<Snapshot>,
}

/// The journal of a transaction.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Record {
    txid: String,
    state: TxState,
    ids: Vec<CheckId>,
    steps: Vec<Step>,
}

/// A transaction, as `history` lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Transaction {
    /// Its id.
    pub txid: String,
    /// Where it stands.
    pub state: TxState,
    /// The checks whose fixes it carries.
    pub ids: Vec<CheckId>,
    /// The files it touched, in the order it changed them.
    pub paths: Vec<String>,
}

impl From<&Record> for Transaction {
    fn from(record: &Record) -> Self {
        Transaction {
            txid: record.txid.clone(),
            state: record.state,
            ids: record.ids.clone(),
            paths: record.steps.iter().map(|s| s.path.clone()).collect(),
        }
    }
}

/// The fix state of one root, at [`STATE_DIR`] inside it.
#[derive(Debug, Clone)]
pub struct State {
    fs: RootFs,
}

const JOURNAL: &str = "journal";
const BACKUP: &str = "backup";
const UNDO: &str = "undo";

fn not_writable(e: impl std::fmt::Display) -> FixError {
    FixError::StateNotWritable {
        message: e.to_string(),
    }
}

impl State {
    /// The state of the tree `fs` reads.
    pub fn new(fs: RootFs) -> Self {
        State { fs }
    }

    /// The host path of a file the doctor writes or restores. Plans record
    /// paths with every link resolved, so the path must still lead to
    /// itself: absolute, without `..`, with no link in its directories and
    /// none in its last component. A write then never follows a link,
    /// planted since or named by a damaged journal, out of the root.
    fn host(&self, path: &str) -> io::Result<PathBuf> {
        let invalid = |what: String| io::Error::new(ErrorKind::InvalidInput, what);
        let (parent, name) = path.rsplit_once('/').unwrap_or(("", path));
        if !path.starts_with('/')
            || matches!(name, "" | "." | "..")
            || path.split('/').any(|part| part == "..")
        {
            return Err(invalid(format!("{path} is not a path the doctor writes")));
        }
        let parent = if parent.is_empty() { "/" } else { parent };
        let resolved = self
            .fs
            .canonical(parent)
            .map_err(|e| invalid(e.to_string()))?;
        if resolved.as_deref() != Some(Path::new(parent)) {
            return Err(invalid(format!(
                "{parent} is no longer the directory it was: a link leads elsewhere"
            )));
        }
        let host = self
            .fs
            .host_path(path)
            .map_err(|e| invalid(e.to_string()))?;
        if fs::symlink_metadata(&host).is_ok_and(|meta| meta.file_type().is_symlink()) {
            return Err(invalid(format!("{path} has become a link")));
        }
        Ok(host)
    }

    /// Owner, group and mode of a file inside the root (links resolved
    /// already); `None` when it does not exist.
    pub(crate) fn owner(&self, path: &str) -> io::Result<Option<Owner>> {
        match fs::symlink_metadata(self.host(path)?) {
            Ok(meta) => Ok(Some(Owner {
                mode: meta.mode() & 0o7777,
                uid: meta.uid(),
                gid: meta.gid(),
            })),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// The state directory on the host: `None` when it does not exist, an
    /// error when the path is something other than a directory (a link
    /// included). Links in `/var/lib` itself resolve inside the root.
    fn existing_dir(&self) -> Result<Option<PathBuf>, FixError> {
        let (parent, name) = STATE_DIR.rsplit_once('/').unwrap_or(("/", STATE_DIR));
        let Some(parent) = self.fs.canonical(parent).map_err(not_writable)? else {
            return Ok(None);
        };
        let dir = self.fs.host_path(&parent).map_err(not_writable)?.join(name);
        match fs::symlink_metadata(&dir) {
            Ok(meta) if meta.is_dir() => Ok(Some(dir)),
            Ok(_) => Err(not_writable(format!(
                "{STATE_DIR} exists and is not a directory"
            ))),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
            Err(e) => Err(not_writable(e)),
        }
    }

    /// The state directory, created with mode 0700 (and any missing
    /// parents) when it does not exist.
    fn create_dir(&self) -> Result<PathBuf, FixError> {
        if let Some(dir) = self.existing_dir()? {
            return Ok(dir);
        }
        let mut current = PathBuf::from("/");
        for part in STATE_DIR.trim_start_matches('/').split('/') {
            let next = current.join(part);
            match self.fs.canonical(&next).map_err(not_writable)? {
                Some(resolved) => {
                    let host = self.fs.host_path(&resolved).map_err(not_writable)?;
                    if !host.is_dir() {
                        return Err(not_writable(format!(
                            "{} is not a directory",
                            next.display()
                        )));
                    }
                    current = resolved;
                }
                None => {
                    if self.fs.entry_exists(&next).map_err(not_writable)? {
                        return Err(not_writable(format!(
                            "{} is a link that leads nowhere",
                            next.display()
                        )));
                    }
                    let host = self
                        .fs
                        .host_path(&current)
                        .map_err(not_writable)?
                        .join(part);
                    let mode = if next == Path::new(STATE_DIR) {
                        0o700
                    } else {
                        0o755
                    };
                    DirBuilder::new()
                        .mode(mode)
                        .create(&host)
                        .map_err(not_writable)?;
                    sync_parent(&host);
                    current = next;
                }
            }
        }
        self.existing_dir()?
            .ok_or_else(|| not_writable(format!("{STATE_DIR} was not created")))
    }

    /// The transaction directories, oldest first: ids sort by creation.
    fn transaction_dirs(&self, dir: &Path) -> Result<Vec<(String, PathBuf)>, FixError> {
        let entries = fs::read_dir(dir).map_err(|e| {
            if e.kind() == ErrorKind::PermissionDenied {
                not_writable(format!(
                    "{e}; its transactions were made by another user, root when `sudo regolith-doctor fix` made them, so run this command as that user"
                ))
            } else {
                not_writable(e)
            }
        })?;
        let mut found = Vec::new();
        for entry in entries {
            let entry = entry.map_err(not_writable)?;
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            if !is_txid(&name) || !entry.file_type().is_ok_and(|t| t.is_dir()) {
                continue;
            }
            found.push((name, entry.path()));
        }
        found.sort();
        Ok(found)
    }

    /// A fresh transaction id: the time in UTC, made later than every
    /// existing id so that ids order by creation.
    pub(crate) fn new_txid(&self) -> String {
        let id = timestamp_id(SystemTime::now());
        // A state directory the doctor cannot read holds nothing it can
        // write to either; the transaction then fails when it starts.
        let newest = self
            .existing_dir()
            .ok()
            .flatten()
            .and_then(|dir| self.transaction_dirs(&dir).ok())
            .and_then(|mut dirs| dirs.pop())
            .map(|(name, _)| name);
        match newest {
            Some(newest) if newest >= id => format!("{newest}-1"),
            _ => id,
        }
    }

    /// The bytes of a file inside the root (links resolved already);
    /// `None` when it does not exist.
    pub(crate) fn read(&self, path: &str) -> io::Result<Option<Vec<u8>>> {
        match fs::read(self.host(path)?) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Whether the doctor can replace `path` with a file of the given
    /// owner, group and mode, found out by doing it with an empty file
    /// next to it, removed straight away.
    pub(crate) fn probe(&self, path: &str, owner: Owner, txid: &str) -> Result<(), Reason> {
        let Ok(target) = self.host(path) else {
            return Err(Reason::NotPermitted);
        };
        let probe = temp_path(&target, txid, "probe");
        let dir_is_roots = target
            .parent()
            .and_then(|dir| fs::metadata(dir).ok())
            .is_some_and(|meta| meta.uid() == 0);
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&probe)
            .map_err(|_| {
                if dir_is_roots {
                    Reason::NeedsRoot
                } else {
                    Reason::NotPermitted
                }
            })?;
        let kept = fchown(&file, Some(owner.uid), Some(owner.gid))
            .and_then(|()| file.set_permissions(Permissions::from_mode(owner.mode)));
        drop(file);
        let _ = fs::remove_file(&probe);
        kept.map_err(|_| {
            if owner.uid == 0 {
                Reason::NeedsRoot
            } else {
                Reason::NotPermitted
            }
        })
    }

    /// Writes `changes` as transaction `txid`: journal, backups, then the
    /// files in order. A failed write rolls back what was written.
    pub(crate) fn commit(
        &self,
        txid: &str,
        ids: &[CheckId],
        changes: &[Change],
    ) -> Result<(), FixError> {
        let state_dir = self.create_dir()?;
        let tx_dir = state_dir.join(txid);
        DirBuilder::new()
            .mode(0o700)
            .create(&tx_dir)
            .map_err(not_writable)?;
        sync_dir(&state_dir);
        let mut record = Record {
            txid: txid.to_owned(),
            state: TxState::Applying,
            ids: ids.to_vec(),
            steps: changes
                .iter()
                .map(|c| Step {
                    path: c.path.clone(),
                    action: c.action,
                    ids: c.ids.clone(),
                    before: Snapshot::of(&c.before, c.owner),
                    after_sha256: c.after_sha256(),
                    undo: None,
                })
                .collect(),
        };
        if let Err(e) = write_record(&tx_dir, &record) {
            let _ = fs::remove_dir_all(&tx_dir);
            return Err(not_writable(e));
        }
        let written = self.write_changes(&tx_dir, txid, changes).and_then(|()| {
            record.state = TxState::Applied;
            write_record(&tx_dir, &record).map_err(|e| (STATE_DIR.to_owned(), e))
        });
        let Err((path, error)) = written else {
            return Ok(());
        };
        record.state = TxState::Applying;
        self.roll_back_apply(&tx_dir, &record)
            .map_err(|e| FixError::RollbackFailed {
                message: format!("cannot write {path} ({error}), nor roll back: {e}"),
                paths: vec![path.clone()],
                transaction: txid.to_owned(),
            })?;
        record.state = TxState::RolledBack;
        let _ = write_record(&tx_dir, &record);
        Err(FixError::WriteFailed {
            message: format!("cannot write {path}: {error}"),
            paths: vec![path],
            transaction: Some(txid.to_owned()),
        })
    }

    fn write_changes(
        &self,
        tx_dir: &Path,
        txid: &str,
        changes: &[Change],
    ) -> Result<(), (String, io::Error)> {
        let backups = tx_dir.join(BACKUP);
        DirBuilder::new()
            .mode(0o700)
            .create(&backups)
            .map_err(|e| (STATE_DIR.to_owned(), e))?;
        sync_dir(tx_dir);
        for (index, change) in changes.iter().enumerate() {
            write_new(&backups.join(index.to_string()), &change.before)
                .map_err(|e| (change.path.clone(), e))?;
        }
        sync_dir(&backups);
        for change in changes {
            let result = self
                .host(&change.path)
                .and_then(|target| match &change.after {
                    Some(after) => replace_file(
                        &target,
                        &temp_path(&target, txid, "new"),
                        after,
                        change.owner,
                    ),
                    None => fs::remove_file(&target).map(|()| sync_parent(&target)),
                });
            result.map_err(|e| (change.path.clone(), e))?;
        }
        Ok(())
    }

    /// Puts back every file of an `applying` transaction that it changed,
    /// and removes its temporary files.
    fn roll_back_apply(&self, tx_dir: &Path, record: &Record) -> io::Result<()> {
        for (index, step) in record.steps.iter().enumerate().rev() {
            let target = self.host(&step.path)?;
            let temp = temp_path(&target, &record.txid, "new");
            remove_if_exists(&temp)?;
            let changed = match step.action {
                Action::Edit => digest(&target)? == step.after_sha256,
                Action::Remove => digest(&target)?.is_none(),
            };
            if changed {
                let backup =
                    read_verified(&tx_dir.join(BACKUP).join(index.to_string()), &step.before)?;
                replace_file(&target, &temp, &backup, step.before.owner())?;
            }
        }
        Ok(())
    }

    /// Puts back every file an `undoing` transaction already restored, and
    /// removes its temporary files.
    fn roll_back_undo(&self, tx_dir: &Path, record: &Record) -> io::Result<()> {
        for (index, step) in record.steps.iter().enumerate() {
            let target = self.host(&step.path)?;
            let temp = temp_path(&target, &record.txid, "old");
            remove_if_exists(&temp)?;
            if digest(&target)?.as_deref() != Some(step.before.sha256.as_str()) {
                continue;
            }
            match (step.action, &step.undo) {
                (Action::Edit, Some(left)) => {
                    let bytes = read_verified(&tx_dir.join(UNDO).join(index.to_string()), left)?;
                    replace_file(&target, &temp, &bytes, left.owner())?;
                }
                (Action::Remove, _) => {
                    fs::remove_file(&target)?;
                    sync_parent(&target);
                }
                (Action::Edit, None) => {}
            }
        }
        Ok(())
    }

    /// Completes what an interrupted run left: an `applying` transaction
    /// is rolled back, an `undoing` one returns to `applied`. Returns the
    /// ids of the transactions it recovered. A tree without a state
    /// directory has nothing to recover, and one whose state directory the
    /// doctor cannot read (root's, for a user) is left to whoever can.
    pub fn recover(&self) -> Result<Vec<String>, FixError> {
        let Ok(Some(dir)) = self.existing_dir() else {
            return Ok(Vec::new());
        };
        let Ok(dirs) = self.transaction_dirs(&dir) else {
            return Ok(Vec::new());
        };
        let mut recovered = Vec::new();
        for (txid, tx_dir) in dirs {
            // A journal that does not verify, or that names another
            // transaction, is not acted on; `history` reports it.
            let Ok(mut record) = read_record(&tx_dir) else {
                continue;
            };
            if record.txid != txid {
                continue;
            }
            let failed = |e: io::Error| FixError::RollbackFailed {
                message: format!("cannot roll back the interrupted transaction {txid}: {e}"),
                paths: record.steps.iter().map(|s| s.path.clone()).collect(),
                transaction: txid.clone(),
            };
            match record.state {
                TxState::Applying => {
                    self.roll_back_apply(&tx_dir, &record).map_err(failed)?;
                    record.state = TxState::RolledBack;
                }
                TxState::Undoing => {
                    self.roll_back_undo(&tx_dir, &record).map_err(failed)?;
                    record.state = TxState::Applied;
                    for step in &mut record.steps {
                        step.undo = None;
                    }
                }
                TxState::Applied | TxState::Undone | TxState::RolledBack => continue,
            }
            write_record(&tx_dir, &record).map_err(not_writable)?;
            let _ = fs::remove_dir_all(tx_dir.join(UNDO));
            recovered.push(txid);
        }
        Ok(recovered)
    }

    /// The transactions, oldest first, and the names of transaction
    /// directories whose journal does not verify.
    pub fn history(&self) -> Result<(Vec<Transaction>, Vec<String>), FixError> {
        let Some(dir) = self.existing_dir()? else {
            return Ok((Vec::new(), Vec::new()));
        };
        let mut transactions = Vec::new();
        let mut damaged = Vec::new();
        for (txid, tx_dir) in self.transaction_dirs(&dir)? {
            match read_record(&tx_dir) {
                Ok(record) if record.txid == txid => transactions.push(Transaction::from(&record)),
                _ => damaged.push(txid),
            }
        }
        Ok((transactions, damaged))
    }

    /// Undoes transaction `txid`, or the newest `applied` one: restores
    /// every file it changed, in reverse order, with its bytes, owner,
    /// group and mode. Refuses, writing nothing, unless the transaction is
    /// `applied`, its journal and backups verify and every file is as it
    /// left it.
    pub fn undo(&self, txid: Option<&str>) -> Result<Transaction, FixError> {
        let refuse = |message: String, paths: Vec<String>| FixError::Changed { message, paths };
        let dir = self.existing_dir()?;
        let dirs = match &dir {
            Some(dir) => self.transaction_dirs(dir)?,
            None => Vec::new(),
        };
        let (tx_dir, mut record) = match txid {
            Some(txid) => {
                let (_, tx_dir) = dirs
                    .iter()
                    .find(|(name, _)| name == txid)
                    .ok_or_else(|| refuse(format!("there is no transaction {txid}"), Vec::new()))?;
                let record = read_record(tx_dir)
                    .ok()
                    .filter(|r| r.txid == txid)
                    .ok_or_else(|| {
                        refuse(format!("the journal of {txid} does not verify"), Vec::new())
                    })?;
                (tx_dir.clone(), record)
            }
            None => dirs
                .iter()
                .rev()
                .find_map(|(name, tx_dir)| {
                    read_record(tx_dir)
                        .ok()
                        .filter(|r| r.txid == *name && r.state == TxState::Applied)
                        .map(|r| (tx_dir.clone(), r))
                })
                .ok_or_else(|| refuse("there is no applied transaction".to_owned(), Vec::new()))?,
        };
        if record.state != TxState::Applied {
            return Err(refuse(
                format!("{} is {}, not applied", record.txid, record.state.as_str()),
                Vec::new(),
            ));
        }
        let mut backups = Vec::new();
        let mut moved = Vec::new();
        for (index, step) in record.steps.iter().enumerate() {
            let backup = read_verified(&tx_dir.join(BACKUP).join(index.to_string()), &step.before);
            let target = self.host(&step.path).ok();
            let current = target.as_deref().map(digest);
            let as_left = match (step.action, current) {
                (Action::Edit, Some(Ok(digest))) => digest == step.after_sha256,
                (Action::Remove, Some(Ok(digest))) => digest.is_none(),
                _ => false,
            };
            match backup {
                Ok(bytes) if as_left => backups.push(bytes),
                Ok(_) => moved.push(step.path.clone()),
                Err(_) => {
                    return Err(refuse(
                        format!("the backup of {} does not verify", step.path),
                        vec![step.path.clone()],
                    ));
                }
            }
        }
        if !moved.is_empty() {
            return Err(refuse(
                format!(
                    "{} changed since {} was applied",
                    moved.join(", "),
                    record.txid
                ),
                moved,
            ));
        }
        let mut denied = Vec::new();
        let mut reason = Reason::NotPermitted;
        for step in &record.steps {
            if let Err(why) = self.probe(&step.path, step.before.owner(), &record.txid) {
                if why == Reason::NeedsRoot {
                    reason = why;
                }
                denied.push(step.path.clone());
            }
        }
        if !denied.is_empty() {
            return Err(FixError::NotPermitted {
                reason,
                paths: denied,
            });
        }

        // Keep what the transaction left, so that an interrupted undo can
        // be rolled back.
        let undo_dir = tx_dir.join(UNDO);
        if let Err((path, error)) = self.save_left(&undo_dir, &mut record) {
            let _ = fs::remove_dir_all(&undo_dir);
            return Err(FixError::WriteFailed {
                message: format!("cannot keep a copy of {path}: {error}"),
                paths: vec![path],
                transaction: Some(record.txid.clone()),
            });
        }
        record.state = TxState::Undoing;
        write_record(&tx_dir, &record).map_err(not_writable)?;

        let restored = record
            .steps
            .iter()
            .zip(&backups)
            .rev()
            .try_for_each(|(step, backup)| {
                let target = self.host(&step.path)?;
                let temp = temp_path(&target, &record.txid, "old");
                replace_file(&target, &temp, backup, step.before.owner())
                    .map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", step.path)))
            });
        if let Err(error) = restored {
            self.roll_back_undo(&tx_dir, &record)
                .map_err(|e| FixError::RollbackFailed {
                    message: format!("cannot undo ({error}), nor roll the undo back: {e}"),
                    paths: Vec::new(),
                    transaction: record.txid.clone(),
                })?;
            record.state = TxState::Applied;
            for step in &mut record.steps {
                step.undo = None;
            }
            let _ = write_record(&tx_dir, &record);
            let _ = fs::remove_dir_all(&undo_dir);
            return Err(FixError::WriteFailed {
                message: format!("cannot undo: {error}"),
                paths: Vec::new(),
                transaction: Some(record.txid.clone()),
            });
        }
        record.state = TxState::Undone;
        for step in &mut record.steps {
            step.undo = None;
        }
        write_record(&tx_dir, &record).map_err(not_writable)?;
        let _ = fs::remove_dir_all(&undo_dir);
        Ok(Transaction::from(&record))
    }
}

impl State {
    /// Copies every file a transaction edited, as it is now, into
    /// `undo_dir`, and records its snapshot in the step.
    fn save_left(&self, undo_dir: &Path, record: &mut Record) -> Result<(), (String, io::Error)> {
        let _ = fs::remove_dir_all(undo_dir);
        DirBuilder::new()
            .mode(0o700)
            .create(undo_dir)
            .map_err(|e| (STATE_DIR.to_owned(), e))?;
        sync_parent(undo_dir);
        for (index, step) in record.steps.iter_mut().enumerate() {
            if step.action != Action::Edit {
                continue;
            }
            let saved = (|| {
                let target = self.host(&step.path)?;
                let meta = fs::metadata(&target)?;
                let bytes = fs::read(&target)?;
                write_new(&undo_dir.join(index.to_string()), &bytes)?;
                Ok(Snapshot::of(
                    &bytes,
                    Owner {
                        mode: meta.mode() & 0o7777,
                        uid: meta.uid(),
                        gid: meta.gid(),
                    },
                ))
            })();
            step.undo = Some(saved.map_err(|e| (step.path.clone(), e))?);
        }
        sync_dir(undo_dir);
        Ok(())
    }
}

/// Whether a name can be a transaction id: `[A-Za-z0-9._-]`, not starting
/// with a dot.
fn is_txid(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('.')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// `YYYYMMDDTHHMMSS.nnnnnnnnnZ`, the time in UTC to the nanosecond.
fn timestamp_id(now: SystemTime) -> String {
    let since = now.duration_since(UNIX_EPOCH).unwrap_or_default();
    let seconds = since.as_secs();
    let (year, month, day) = civil_from_days((seconds / 86_400) as i64);
    let time = seconds % 86_400;
    format!(
        "{year:04}{month:02}{day:02}T{:02}{:02}{:02}.{:09}Z",
        time / 3600,
        time / 60 % 60,
        time % 60,
        since.subsec_nanos()
    )
}

/// The proleptic Gregorian date of a day counted from 1970-01-01.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let day_of_era = z.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = (day_of_year - (153 * shifted_month + 2) / 5 + 1) as u32;
    let month = if shifted_month < 10 {
        shifted_month + 3
    } else {
        shifted_month - 9
    } as u32;
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

/// A temporary file next to `target`: `.<name>.<txid>.<suffix>`.
fn temp_path(target: &Path, txid: &str, suffix: &str) -> PathBuf {
    let name = target
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    target.with_file_name(format!(".{name}.{txid}.{suffix}"))
}

/// The SHA-256 of a file; `None` when it does not exist.
fn digest(path: &Path) -> io::Result<Option<String>> {
    match fs::symlink_metadata(path) {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
        Ok(_) => Ok(Some(sha256::hex(&fs::read(path)?))),
    }
}

/// Reads a backup and checks it against its snapshot.
fn read_verified(path: &Path, snapshot: &Snapshot) -> io::Result<Vec<u8>> {
    let bytes = fs::read(path)?;
    if bytes.len() as u64 != snapshot.size || sha256::hex(&bytes) != snapshot.sha256 {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            format!("{} does not match its record", path.display()),
        ));
    }
    Ok(bytes)
}

fn remove_if_exists(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// Creates a file that must not exist yet, with mode 0600, and writes it
/// to disk.
fn write_new(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

/// Replaces `target` with `bytes` atomically: the bytes go to `temp`, in
/// the same directory, which gets `owner` and is then renamed over the
/// target. On failure the temporary file is removed and the target is
/// untouched.
fn replace_file(target: &Path, temp: &Path, bytes: &[u8], owner: Owner) -> io::Result<()> {
    // The files fixes change are configuration; an executable set-id one
    // could only come from a damaged or forged journal.
    if owner.mode & 0o6000 != 0 && owner.mode & 0o111 != 0 {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            format!(
                "{} would be an executable set-id file (mode {:o})",
                target.display(),
                owner.mode
            ),
        ));
    }
    let result = (|| {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(temp)?;
        file.write_all(bytes)?;
        // The owner first: changing it clears the set-id bits.
        fchown(&file, Some(owner.uid), Some(owner.gid))?;
        file.set_permissions(Permissions::from_mode(owner.mode))?;
        file.sync_all()?;
        drop(file);
        fs::rename(temp, target)
    })();
    if result.is_err() {
        let _ = fs::remove_file(temp);
    } else {
        sync_parent(target);
    }
    result
}

/// Flushes a directory's entries to disk, as far as the system allows.
fn sync_dir(dir: &Path) {
    if let Ok(dir) = File::open(dir) {
        let _ = dir.sync_all();
    }
}

fn sync_parent(path: &Path) {
    if let Some(parent) = path.parent() {
        sync_dir(parent);
    }
}

/// Writes the journal: the SHA-256 of the JSON record, a newline, the
/// record; through a temporary file and a rename.
fn write_record(tx_dir: &Path, record: &Record) -> io::Result<()> {
    let body = serde_json::to_vec_pretty(record).map_err(io::Error::other)?;
    let mut text = sha256::hex(&body).into_bytes();
    text.push(b'\n');
    text.extend_from_slice(&body);
    let temp = tx_dir.join(format!("{JOURNAL}.new"));
    remove_if_exists(&temp)?;
    write_new(&temp, &text)?;
    fs::rename(&temp, tx_dir.join(JOURNAL))?;
    sync_dir(tx_dir);
    Ok(())
}

/// Reads and verifies the journal.
fn read_record(tx_dir: &Path) -> io::Result<Record> {
    let text = fs::read(tx_dir.join(JOURNAL))?;
    let invalid = |what: &str| io::Error::new(ErrorKind::InvalidData, what.to_owned());
    let newline = text
        .iter()
        .position(|&b| b == b'\n')
        .ok_or_else(|| invalid("no digest line"))?;
    let (digest_line, body) = (&text[..newline], &text[newline + 1..]);
    if digest_line != sha256::hex(body).as_bytes() {
        return Err(invalid("the journal does not match its digest"));
    }
    serde_json::from_slice(body).map_err(|e| invalid(&e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_utc_times_that_sort() {
        let at = |s: u64| timestamp_id(UNIX_EPOCH + std::time::Duration::from_secs(s));
        assert_eq!(at(0), "19700101T000000.000000000Z");
        assert_eq!(at(1_700_000_000), "20231114T221320.000000000Z");
        assert_eq!(at(951_782_400), "20000229T000000.000000000Z");
        assert!(at(1_700_000_000) < at(1_700_000_001));
        assert!(is_txid(&at(5)));
        assert!(!is_txid(".x") && !is_txid("a/b") && !is_txid(""));
        assert!("20231114T221320.000000000Z" < "20231114T221320.000000000Z-1");
    }

    #[test]
    fn temporary_names_sit_next_to_the_target() {
        assert_eq!(
            temp_path(Path::new("/r/etc/apt/x.list"), "T1", "new"),
            Path::new("/r/etc/apt/.x.list.T1.new")
        );
    }

    use crate::testutil::TempTree;

    /// A change of a file the tree holds with `before`.
    fn change(tree: &TempTree, path: &str, before: &str, after: Option<&str>) -> Change {
        tree.file(path, before);
        let meta = fs::metadata(tree.path(path)).unwrap();
        Change {
            path: path.to_owned(),
            action: if after.is_some() {
                Action::Edit
            } else {
                Action::Remove
            },
            ids: Vec::new(),
            before: before.into(),
            after: after.map(Into::into),
            owner: Owner {
                mode: meta.mode() & 0o7777,
                uid: meta.uid(),
                gid: meta.gid(),
            },
        }
    }

    fn state_of(tree: &TempTree) -> State {
        State::new(RootFs::new(tree.root()).unwrap())
    }

    #[test]
    fn an_interrupted_transaction_is_rolled_back_by_the_next_run() {
        let tree = TempTree::new();
        let changes = vec![
            change(&tree, "/etc/a", "a\n", Some("A\n")),
            change(&tree, "/etc/b", "b\n", None),
        ];
        let state = state_of(&tree);
        state.commit("T1", &[], &changes).unwrap();
        assert_eq!(fs::read(tree.path("/etc/a")).unwrap(), b"A\n");
        assert!(!tree.path("/etc/b").exists());
        // As if the process had died before the journal said `applied`,
        // leaving a temporary file behind.
        let tx_dir = tree.path("/var/lib/regolith-doctor/T1");
        let mut record = read_record(&tx_dir).unwrap();
        record.state = TxState::Applying;
        write_record(&tx_dir, &record).unwrap();
        tree.file("/etc/.b.T1.new", "partial");
        assert_eq!(state.recover().unwrap(), ["T1"]);
        assert_eq!(fs::read(tree.path("/etc/a")).unwrap(), b"a\n");
        assert_eq!(fs::read(tree.path("/etc/b")).unwrap(), b"b\n");
        assert!(!tree.path("/etc/.b.T1.new").exists());
        let (history, damaged) = state.history().unwrap();
        assert_eq!(history[0].state, TxState::RolledBack);
        assert!(damaged.is_empty());
        assert!(state.recover().unwrap().is_empty());
    }

    #[test]
    fn undo_refuses_a_changed_file_and_restores_an_unchanged_one() {
        let tree = TempTree::new();
        let changes = vec![
            change(&tree, "/etc/a", "a\n", Some("A\n")),
            change(&tree, "/etc/b", "b\n", None),
        ];
        let state = state_of(&tree);
        state.commit("T1", &[], &changes).unwrap();
        tree.file("/etc/a", "edited\n");
        assert!(
            matches!(state.undo(None), Err(FixError::Changed { paths, .. }) if paths == ["/etc/a"])
        );
        assert_eq!(fs::read(tree.path("/etc/a")).unwrap(), b"edited\n");
        tree.file("/etc/a", "A\n");
        let undone = state.undo(Some("T1")).unwrap();
        assert_eq!(undone.state, TxState::Undone);
        assert_eq!(fs::read(tree.path("/etc/a")).unwrap(), b"a\n");
        assert_eq!(fs::read(tree.path("/etc/b")).unwrap(), b"b\n");
        assert!(matches!(
            state.undo(Some("T1")),
            Err(FixError::Changed { .. })
        ));
        assert!(matches!(
            state.undo(Some("T2")),
            Err(FixError::Changed { .. })
        ));
    }

    #[test]
    fn a_damaged_journal_is_noticed() {
        let tree = TempTree::new();
        let changes = vec![change(&tree, "/etc/a", "a\n", Some("A\n"))];
        let state = state_of(&tree);
        state.commit("T1", &[], &changes).unwrap();
        let journal = tree.path("/var/lib/regolith-doctor/T1/journal");
        let mut text = fs::read(&journal).unwrap();
        text.extend_from_slice(b" ");
        fs::write(&journal, text).unwrap();
        assert!(matches!(state.undo(None), Err(FixError::Changed { .. })));
        assert_eq!(state.history().unwrap().1, ["T1"]);
    }

    #[test]
    fn undo_writes_nothing_through_a_directory_that_became_a_link() {
        let tree = TempTree::new();
        let changes = vec![change(&tree, "/etc/apt/x.list", "a\n", Some("A\n"))];
        let state = state_of(&tree);
        state.commit("T1", &[], &changes).unwrap();
        // The directory moves elsewhere and a link takes its place: the
        // file still has the transaction's bytes, seen through the link.
        fs::rename(tree.path("/etc/apt"), tree.path("/elsewhere")).unwrap();
        std::os::unix::fs::symlink("../elsewhere", tree.path("/etc/apt")).unwrap();
        assert!(matches!(state.undo(None), Err(FixError::Changed { .. })));
        assert_eq!(fs::read(tree.path("/elsewhere/x.list")).unwrap(), b"A\n");
    }

    #[test]
    fn recovery_follows_no_link_a_journal_names() {
        let tree = TempTree::new();
        tree.file("/outside/keep", "keep\n");
        let changes = vec![change(&tree, "/etc/a", "a\n", Some("A\n"))];
        let state = state_of(&tree);
        state.commit("T1", &[], &changes).unwrap();
        // A journal (digest and all) whose step leads through a link in
        // the root to a file the transaction never had.
        std::os::unix::fs::symlink("../outside", tree.path("/etc/link")).unwrap();
        let tx_dir = tree.path("/var/lib/regolith-doctor/T1");
        let mut record = read_record(&tx_dir).unwrap();
        record.state = TxState::Applying;
        record.steps[0].path = "/etc/link/keep".to_owned();
        record.steps[0].after_sha256 = Some(sha256::hex(b"keep\n"));
        write_record(&tx_dir, &record).unwrap();
        let error = state.recover().unwrap_err();
        assert!(matches!(error, FixError::RollbackFailed { .. }), "{error}");
        assert_eq!(error.reason(), Some(Reason::RollbackFailed));
        assert_eq!(fs::read(tree.path("/outside/keep")).unwrap(), b"keep\n");
        // The transaction stays as it was, for whoever repairs it.
        assert_eq!(state.history().unwrap().0[0].state, TxState::Applying);
    }

    #[test]
    fn a_journal_with_another_id_is_not_acted_on() {
        let tree = TempTree::new();
        let changes = vec![change(&tree, "/etc/a", "a\n", Some("A\n"))];
        let state = state_of(&tree);
        state.commit("T1", &[], &changes).unwrap();
        let tx_dir = tree.path("/var/lib/regolith-doctor/T1");
        let mut record = read_record(&tx_dir).unwrap();
        record.state = TxState::Applying;
        record.txid = "T2".to_owned();
        write_record(&tx_dir, &record).unwrap();
        assert!(state.recover().unwrap().is_empty());
        assert_eq!(fs::read(tree.path("/etc/a")).unwrap(), b"A\n");
        assert_eq!(state.history().unwrap().1, ["T1"]);
    }

    #[test]
    fn a_missing_backup_stops_recovery_and_says_so() {
        let tree = TempTree::new();
        let changes = vec![change(&tree, "/etc/a", "a\n", Some("A\n"))];
        let state = state_of(&tree);
        state.commit("T1", &[], &changes).unwrap();
        let tx_dir = tree.path("/var/lib/regolith-doctor/T1");
        let mut record = read_record(&tx_dir).unwrap();
        record.state = TxState::Applying;
        write_record(&tx_dir, &record).unwrap();
        fs::remove_file(tx_dir.join(BACKUP).join("0")).unwrap();
        let error = state.recover().unwrap_err();
        assert!(matches!(error, FixError::RollbackFailed { .. }));
        assert!(!error.to_string().contains("every change was rolled back"));
        assert!(error.to_string().contains("/var/lib/regolith-doctor/T1"));
    }

    #[test]
    fn no_executable_set_id_file_is_written() {
        let tree = TempTree::new();
        tree.file("/etc/a", "a\n");
        let target = tree.path("/etc/a");
        let mut owner = {
            let meta = fs::metadata(&target).unwrap();
            Owner {
                mode: 0o4755,
                uid: meta.uid(),
                gid: meta.gid(),
            }
        };
        let temp = temp_path(&target, "T1", "new");
        assert!(replace_file(&target, &temp, b"x", owner).is_err());
        assert_eq!(fs::read(&target).unwrap(), b"a\n");
        owner.mode = 0o644;
        replace_file(&target, &temp, b"x", owner).unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"x");
    }
}
