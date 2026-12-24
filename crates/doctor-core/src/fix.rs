//! The fix engine.
//!
//! - A check with file fixes returns, for each finding, a [`Proposal`]: the
//!   finding and the [`FileEdit`]s that fix it ([`Repair::Edits`]), or why
//!   it has none. A check whose fixes are commands the user runs gives the
//!   command and the one that undoes it, if any ([`Repair::Command`]); the
//!   doctor never runs them. A check whose fix is an action in the running
//!   session gives the action ([`Repair::Action`]); the doctor performs
//!   it only in a live session, and leaves it to the user otherwise
//!   ([`Reason::NeedsSession`]). Checks without any of these leave every
//!   finding to the user ([`Check::fixes`](crate::Check::fixes)).
//! - A [`Plan`] gathers the proposals of one run: one [`Change`] per file,
//!   carrying every accepted fix that touches it, in the byte order of the
//!   paths. It can be shown as a unified diff or as a [`PlanDoc`], and a
//!   stored plan can be checked against the files as they are now.
//! - [`Plan::apply`] writes the accepted changes as a transaction of a
//!   [`State`] directory inside the root: each file is replaced through a
//!   temporary file next to it that already has the original's owner,
//!   group and mode, after its old bytes were backed up and the
//!   transaction journalled. A failed write rolls everything back; an
//!   interrupted run is rolled back by the next one ([`State::recover`]).
//!   Changes inside the home directory go to the home's store, the others
//!   to the system's ([`Stores`]); a run with both writes two
//!   transactions, the system's first.
//! - [`State::undo`] restores a transaction's files byte for byte, in
//!   reverse order; [`State::history`] lists the transactions.
//!
//! Whether the doctor may change a file is found out by trying, with the
//! rights it runs with: a file it cannot replace while keeping its owner,
//! group and mode is skipped, with a [`Reason`] and the command that would
//! work. Nothing is written outside the root.
//!
//! A change may also move a file aside ([`Action::Move`]): the file is
//! renamed, unchanged, both ends inside the home; the directories missing
//! above its new path are made with mode 0755 and recorded in the journal.
//! Nothing may sit at the new path, and no component of either path may
//! be a link. `undo` carries the file back while it is as the move left it
//! and its old place is free, then removes those directories, deepest
//! first, while they are empty. A file a fix moves takes no other edit:
//! the other fixes of that file are left to the user
//! ([`Reason::FileMoved`]).
//!
//! A change may also create a file ([`Action::Create`]): it is written
//! with mode 0644, the directories missing above it are made with mode
//! 0755 and recorded in the journal, and `undo` removes the file (while it
//! is as created) and then those directories, deepest first, while they
//! are empty. A file whose path goes through a link, or where something
//! sits already, is not created: its fixes are skipped
//! ([`Reason::ThroughLink`], [`Reason::Occupied`]) and the others apply.
//! A created file that an enabled apt source entry still names in its
//! `Signed-By` once the transaction is undone, in a source file another
//! applied transaction changed, stays: that later fix relies on it (see
//! [`State::undo`]).
//!
//! A change may also give an existing file new bytes whole
//! ([`Edit::Replace`]), such as a keyring replaced by the doctor's own:
//! the plan reports it with the kind word of the edit
//! ([`ChangeKind`]), and `undo` puts the old bytes back.
//!
//! Fixes of one run that create, or replace, one file with the same bytes
//! make one change of it, written once and listed once.

mod plan;
mod state;
mod stores;

use serde::{Deserialize, Serialize};

use crate::edit::sources::SourceOp;
use crate::finding::Finding;
use crate::sources::Format;

pub use crate::probe::action::SessionAction;
pub use plan::{
    Action, ActionDoc, Applied, CREATED_DIR_MODE, CREATED_MODE, Change, ChangeDoc, ChangeKind,
    Item, ManualDoc, Outcome, Plan, PlanDoc, Skip,
};
pub use state::{State, Transaction, TxState};
pub use stores::Stores;

/// A fix the user applies by running a command, with the command that
/// undoes it when there is one. Each is one line of POSIX shell words.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Command {
    /// The command that fixes the finding.
    pub command: String,
    /// The command that restores what was there before; `None` for a
    /// command nothing undoes (reloading resources, stopping a process).
    pub undo: Option<String>,
}

/// Version of the plan document. Bump it on any incompatible change.
pub const PLAN_SCHEMA_VERSION: u32 = 1;

/// Where the fix state of changes outside any home lives, as a path inside
/// the root.
pub const STATE_DIR: &str = "/var/lib/regolith-doctor";

/// Where the fix state of changes inside a home lives, relative to the
/// home.
pub const HOME_STATE_DIR: &str = ".local/state/regolith-doctor";

/// What a fix does to one file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Edit {
    /// Changes one apt source entry, found by its line (as in
    /// [`Entry::line`](crate::sources::Entry::line)).
    Source {
        /// The file's format.
        format: Format,
        /// The entry's line.
        line: u32,
        /// What to change, in order.
        ops: Vec<SourceOp>,
    },
    /// Deletes every assignment of the apt setting `key` (normalized as
    /// [`apt_conf::normalize`](crate::apt_conf::normalize) does) whose value
    /// is a true value (`value` true) or a false one (`value` false). A
    /// configuration file left with nothing but whitespace is removed.
    RemoveAptSetting {
        /// The normalized name.
        key: String,
        /// Which values go.
        value: bool,
    },
    /// Marks a package as manually installed in apt's `extended_states`,
    /// as `apt-mark manual` does.
    MarkManual {
        /// The package.
        package: String,
        /// The native architecture, when known.
        native: Option<String>,
    },
    /// Replaces the bytes `range` of the file, which must still be
    /// `expect`, by `with`. The session and resource fixes work their edits out from
    /// the file's bytes themselves.
    Splice {
        /// The bytes replaced; empty for an insertion.
        range: std::ops::Range<usize>,
        /// What they are now.
        expect: Vec<u8>,
        /// What replaces them.
        with: Vec<u8>,
    },
    /// Creates the file, which must not exist, with these bytes (see
    /// [`Action::Create`]).
    Create {
        /// The new file's bytes.
        bytes: Vec<u8>,
    },
    /// Gives the file, which must exist, these bytes whole. Replacing one
    /// file twice with the same bytes is one replacement; it combines with
    /// no other edit of the file.
    Replace {
        /// The file's new bytes.
        bytes: Vec<u8>,
        /// The word the plan reports the change with.
        kind: ChangeKind,
    },
    /// Moves the file, unchanged, to `to`, a path inside the root, making
    /// the directories missing above it (see [`Action::Move`]). A move
    /// combines with identical moves of the same file only.
    Move {
        /// Where the file goes.
        to: String,
    },
    /// Moves the symbolic link itself to a sibling, preserving its target.
    MoveLink {
        /// Where the link goes.
        to: String,
    },
    /// Removes a symbolic link, keeping its target for undo.
    RemoveLink {
        /// The exact target the link must still have.
        target: std::path::PathBuf,
    },
    /// Creates a symbolic link at a free path, making missing directories.
    CreateLink {
        /// What the link points at, written as given.
        target: String,
    },
    /// Appends a line to the file, first ending its last line with a
    /// newline when it lacks one; creates the file when it does not
    /// exist. The same line asked for twice is appended once.
    Append {
        /// The line, its newline included.
        line: Vec<u8>,
    },
    /// Adds a newline at the end of a file whose last byte is not one.
    EndWithNewline,
}

impl Edit {
    fn move_destination(&self) -> Option<&String> {
        match self {
            Self::Move { to } | Self::MoveLink { to } => Some(to),
            _ => None,
        }
    }
}

/// An edit of one file, given as a path inside the root (the path the
/// finding names; links are resolved when the plan is made).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileEdit {
    /// The file.
    pub path: String,
    /// What changes.
    pub edit: Edit,
}

/// How a finding is fixed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Repair {
    /// The finding has no file fix; its own text says what to do.
    None,
    /// These edits fix it.
    Edits(Vec<FileEdit>),
    /// It has a file fix, but the fix cannot be made, for this reason.
    Refused(Reason),
    /// It has no file fix; the user runs this command (in their session)
    /// to fix it.
    Command(Command),
    /// It has no file fix; the doctor performs this action in the running
    /// session.
    Action(SessionAction),
    /// It has no file fix; the user adds these resource lines (`name:
    /// value`) to their Xresources file to fix it.
    Resources(Vec<String>),
}

/// A finding with its repair.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Proposal {
    /// The finding, exactly as `check` reports it.
    pub finding: Finding,
    /// How to fix it.
    pub repair: Repair,
}

impl Proposal {
    /// A finding left to the user.
    pub fn manual(finding: Finding) -> Self {
        Proposal {
            finding,
            repair: Repair::None,
        }
    }
}

/// Why a fix was not applied, or why a command refused to act.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Reason {
    /// The finding has no file fix.
    Manual,
    /// The edit would also change a non-Regolith URI's entries of a deb822
    /// stanza.
    SharedStanza,
    /// After the edit, two entries would configure one source (URI and
    /// suite) with different `Signed-By` values, so apt would refuse to
    /// read any source.
    ConflictingSignedBy,
    /// The file has more than one hard link.
    Hardlinked,
    /// The file, or its directory, is owned by root.
    NeedsRoot,
    /// The doctor's rights do not suffice for another reason.
    NotPermitted,
    /// The fix was not confirmed.
    Declined,
    /// Bytes, records or backups no longer match what was planned or
    /// applied.
    Changed,
    /// The state directory cannot be created or written, or is not a
    /// directory.
    StateNotWritable,
    /// A write failed and the transaction was rolled back.
    WriteFailed,
    /// A transaction could not be rolled back; its journal and backups stay
    /// in the state directory, and `fix` and `undo` refuse to act until it
    /// can be.
    RollbackFailed,
    /// The setting is locked by the administrator, so no command of the
    /// user's can change it.
    Locked,
    /// The file to create would be made through a symbolic link: a
    /// directory on its path is one (a folder linked into a dotfiles
    /// checkout, say). The doctor writes nothing through a link.
    ThroughLink,
    /// Something sits where the file is to be created (a link that leads
    /// nowhere included), or where a directory above it should be.
    Occupied,
    /// The fix is an action in a running session and there is no session
    /// to act on: the findings come from a snapshot or another root, or
    /// the session is gone.
    NeedsSession,
    /// Something already sits where a move would put its file (a link
    /// that leads nowhere included), so nothing is moved.
    DestinationExists,
    /// Another fix moves the file away, leaving nothing for this fix to
    /// edit.
    FileMoved,
    /// The installed `regolith-archive-keyring` package records another
    /// checksum for the archive keyring than the bytes the doctor would
    /// write, so the package manager would flag the file afterwards.
    PackageKeyringDiffers,
    /// The file the fix would create is there already.
    FileExists,
}

impl Reason {
    /// The reason's word.
    pub fn as_str(self) -> &'static str {
        match self {
            Reason::Manual => "manual",
            Reason::SharedStanza => "shared-stanza",
            Reason::ConflictingSignedBy => "conflicting-signed-by",
            Reason::Hardlinked => "hardlinked",
            Reason::NeedsRoot => "needs-root",
            Reason::NotPermitted => "not-permitted",
            Reason::Declined => "declined",
            Reason::Changed => "changed",
            Reason::StateNotWritable => "state-not-writable",
            Reason::WriteFailed => "write-failed",
            Reason::RollbackFailed => "rollback-failed",
            Reason::Locked => "locked",
            Reason::ThroughLink => "through-link",
            Reason::Occupied => "occupied",
            Reason::NeedsSession => "needs-session",
            Reason::DestinationExists => "destination-exists",
            Reason::FileMoved => "file-moved",
            Reason::PackageKeyringDiffers => "package-keyring-differs",
            Reason::FileExists => "file-exists",
        }
    }
}

impl std::fmt::Display for Reason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Why `fix` or `undo` changed nothing, or undid what it had done.
#[derive(Debug, thiserror::Error)]
pub enum FixError {
    /// A file, a stored plan, a journal or a backup is not what it should
    /// be; nothing was written.
    #[error("{message}")]
    Changed {
        /// What does not match.
        message: String,
        /// The files concerned, as paths inside the root.
        paths: Vec<String>,
    },
    /// The state directory cannot be used; nothing was written.
    #[error("cannot use the state directory {dir}: {message}")]
    StateNotWritable {
        /// The state directory, as a path inside the root.
        dir: String,
        /// What went wrong.
        message: String,
    },
    /// A write failed; every file was restored.
    #[error("{message}; every change was rolled back")]
    WriteFailed {
        /// What went wrong.
        message: String,
        /// The file whose write failed.
        paths: Vec<String>,
        /// The transaction, now rolled back.
        transaction: Option<String>,
    },
    /// A transaction could not be rolled back, neither right away nor when
    /// recovering it; files may be half changed. The journal and backups
    /// stay in the transaction's directory.
    #[error(
        "{message}; the journal and the backups of the files' previous bytes are kept in {STATE_DIR}/{transaction}, and fix and undo refuse to run until the transaction can be rolled back"
    )]
    RollbackFailed {
        /// What went wrong.
        message: String,
        /// The files of the transaction.
        paths: Vec<String>,
        /// The transaction.
        transaction: String,
    },
    /// The doctor may not restore these files with its rights; nothing was
    /// written.
    #[error("cannot restore {} with the current rights", paths.join(", "))]
    NotPermitted {
        /// `needs-root` or `not-permitted`.
        reason: Reason,
        /// The files.
        paths: Vec<String>,
    },
    /// The plan could not be made, for example because a check failed to
    /// run.
    #[error("{0}")]
    Plan(String),
}

impl FixError {
    /// The reason word, for every error but a failed plan.
    pub fn reason(&self) -> Option<Reason> {
        match self {
            FixError::Changed { .. } => Some(Reason::Changed),
            FixError::StateNotWritable { .. } => Some(Reason::StateNotWritable),
            FixError::WriteFailed { .. } => Some(Reason::WriteFailed),
            FixError::RollbackFailed { .. } => Some(Reason::RollbackFailed),
            FixError::NotPermitted { reason, .. } => Some(*reason),
            FixError::Plan(_) => None,
        }
    }

    /// The files concerned.
    pub fn paths(&self) -> &[String] {
        match self {
            FixError::Changed { paths, .. }
            | FixError::WriteFailed { paths, .. }
            | FixError::RollbackFailed { paths, .. }
            | FixError::NotPermitted { paths, .. } => paths,
            FixError::StateNotWritable { .. } | FixError::Plan(_) => &[],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_reason_word_is_its_name_in_json() {
        let all = [
            Reason::Manual,
            Reason::SharedStanza,
            Reason::ConflictingSignedBy,
            Reason::Hardlinked,
            Reason::NeedsRoot,
            Reason::NotPermitted,
            Reason::Declined,
            Reason::Changed,
            Reason::StateNotWritable,
            Reason::WriteFailed,
            Reason::RollbackFailed,
            Reason::Locked,
            Reason::ThroughLink,
            Reason::Occupied,
            Reason::NeedsSession,
            Reason::DestinationExists,
            Reason::FileMoved,
            Reason::PackageKeyringDiffers,
            Reason::FileExists,
        ];
        for reason in all {
            assert_eq!(
                serde_json::to_value(reason).unwrap(),
                serde_json::Value::from(reason.as_str())
            );
            assert_eq!(reason.to_string(), reason.as_str());
        }
    }

    #[test]
    fn each_error_has_its_reason_files_and_text() {
        let paths = vec!["/etc/a".to_owned()];
        let errors = [
            (
                FixError::Changed {
                    message: "/etc/a changed".into(),
                    paths: paths.clone(),
                },
                Some(Reason::Changed),
                "/etc/a changed".to_owned(),
            ),
            (
                FixError::StateNotWritable {
                    dir: STATE_DIR.into(),
                    message: "read-only".into(),
                },
                Some(Reason::StateNotWritable),
                format!("cannot use the state directory {STATE_DIR}: read-only"),
            ),
            (
                FixError::WriteFailed {
                    message: "cannot write /etc/a".into(),
                    paths: paths.clone(),
                    transaction: None,
                },
                Some(Reason::WriteFailed),
                "cannot write /etc/a; every change was rolled back".to_owned(),
            ),
            (
                FixError::RollbackFailed {
                    message: "cannot roll back".into(),
                    paths: paths.clone(),
                    transaction: "T1".into(),
                },
                Some(Reason::RollbackFailed),
                format!(
                    "cannot roll back; the journal and the backups of the files' previous bytes are kept in {STATE_DIR}/T1, and fix and undo refuse to run until the transaction can be rolled back"
                ),
            ),
            (
                FixError::NotPermitted {
                    reason: Reason::NeedsRoot,
                    paths: vec!["/etc/a".into(), "/etc/b".into()],
                },
                Some(Reason::NeedsRoot),
                "cannot restore /etc/a, /etc/b with the current rights".to_owned(),
            ),
            (FixError::Plan("no plan".into()), None, "no plan".to_owned()),
        ];
        for (error, reason, text) in errors {
            assert_eq!(error.reason(), reason, "{error:?}");
            assert_eq!(error.to_string(), text);
            let expected: &[&str] = match &error {
                FixError::StateNotWritable { .. } | FixError::Plan(_) => &[],
                FixError::NotPermitted { .. } => &["/etc/a", "/etc/b"],
                _ => &["/etc/a"],
            };
            assert_eq!(error.paths(), expected);
        }
    }
}
