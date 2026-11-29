//! Core types shared by every part of regolith-doctor.
//!
//! The pieces are deliberately small:
//!
//! - [`id`]: stable check identifiers such as `ENV-001`.
//! - [`finding`]: severities, sessions, findings and fix proposals.
//! - [`report`]: the result of one run, its JSON form and its exit code.
//! - [`registry`]: the [`Check`](registry::Check) trait and the registry that runs checks.
//! - [`rootfs`]: all file access, relative to the `--root` directory, with
//!   symbolic links resolved as inside a chroot.
//! - [`os_release`]: a reader for `os-release` files and files in the same
//!   syntax.
//! - [`sources`]: apt source entries, one-line and deb822.
//! - [`apt_conf`]: apt configuration assignments.
//! - [`dpkg`]: the parts of dpkg's status file the checks need.
//! - [`openpgp`]: public keys, fingerprints and expiry from apt keyrings.
//!
//! Checks never read the live system directly; they go through
//! [`rootfs::RootFs`] so that the same code runs against `/` and against a
//! fixture tree.

pub mod apt_conf;
pub mod dpkg;
pub mod finding;
pub mod id;
pub mod openpgp;
pub mod os_release;
pub mod registry;
pub mod report;
pub mod rootfs;
pub mod sources;

#[cfg(any(test, feature = "testing"))]
pub mod testutil;

pub use finding::{Evidence, Finding, FixClass, FixProposal, Session, Severity};
pub use id::{Area, CheckId, ParseIdError};
pub use registry::{Check, CheckError, CheckInfo, Context, Registry, Selection};
pub use report::{ExitStatus, Report};
pub use rootfs::{FileKind, FsError, RootFs};
