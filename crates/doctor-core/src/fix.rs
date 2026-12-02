//! The fix engine.
//!
//! - A check with file fixes returns, for each finding, a [`Proposal`]: the
//!   finding and the [`FileEdit`]s that fix it ([`Repair::Edits`]), or why
//!   it has none. A check whose fixes are commands the user runs gives the
//!   command and the one that undoes it ([`Repair::Command`]); the doctor
//!   never runs them. Checks without either leave every finding to the
//!   user ([`Check::fixes`](crate::Check::fixes)).
//! - A [`Plan`] gathers the proposals of one run: one [`Change`] per file,
//!   carrying every accepted fix that touches it, in the byte order of the
//!   paths. It can be shown as a unified diff or as a [`PlanDoc`], and a
//!   stored plan can be checked against the files as they are now.
//! - [`Plan::apply`] writes the accepted changes as one transaction of the
//!   [`State`] directory inside the root: each file is replaced through a
//!   temporary file next to it that already has the original's owner,
//!   group and mode, after its old bytes were backed up and the
//!   transaction journalled. A failed write rolls everything back; an
//!   interrupted run is rolled back by the next one ([`State::recover`]).
//! - [`State::undo`] restores a transaction's files byte for byte, in
//!   reverse order; [`State::history`] lists the transactions.
//!
//! Whether the doctor may change a file is found out by trying, with the
//! rights it runs with: a file it cannot replace while keeping its owner,
//! group and mode is skipped, with a [`Reason`] and the command that would
//! work. Nothing is written outside the root.

mod plan;
mod state;

use serde::{Deserialize, Serialize};

use crate::edit::sources::SourceOp;
use crate::finding::Finding;
use crate::sources::Format;

pub use plan::{Action, Applied, Change, ChangeDoc, Item, ManualDoc, Outcome, Plan, PlanDoc, Skip};
pub use state::{State, Transaction, TxState};

/// A fix the user applies by running a command, with the command that
/// undoes it. Each is one line of POSIX shell words.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Command {
    /// The command that fixes the finding.
    pub command: String,
    /// The command that restores what was there before.
    pub undo: String,
}

/// Version of the plan document. Bump it on any incompatible change.
pub const PLAN_SCHEMA_VERSION: u32 = 1;

/// Where the fix state lives, as a path inside the root.
pub const STATE_DIR: &str = "/var/lib/regolith-doctor";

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
    #[error("cannot use the state directory {STATE_DIR}: {message}")]
    StateNotWritable {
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
