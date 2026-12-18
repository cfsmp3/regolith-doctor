//! The rpm counterparts of the PKG checks, from rpm's database and dnf's
//! state, for Fedora:
//!
//! - PKG-002: core Regolith packages `dnf autoremove` would remove, from
//!   dnf5's install reasons ([`autoremove`]);
//! - PKG-003: Regolith packages dnf's versionlock holds ([`lock`]);
//! - PKG-005: declared conflicts and obsoletes between installed packages,
//!   and paths two packages list differently ([`conflicts`]);
//! - PKG-007: files of Regolith packages that `rpm -V` would report as
//!   missing or changed, and configuration rpm set aside on an update
//!   ([`verify`]);
//! - PKG-008: installed versions with a known bug, by upstream version
//!   (in `tables`);
//! - PKG-012, which has no dpkg counterpart: Regolith packages another
//!   COPR or source built, known by name ([`foreign`]);
//! - PKG-013, which has no dpkg counterpart either: Regolith packages
//!   whose requirements no installed package meets, and packages installed
//!   twice ([`deps`]).
//!
//! A *Regolith package* on an rpm system is one the Regolith COPR built:
//! COPR writes `Fedora Copr - group @regolith` as the vendor of every
//! package of the `@regolith` group's projects. Package names play no part
//! in that, as the version suffix alone tells a Regolith package on dpkg
//! systems.
//!
//! PKG-004 and PKG-009 read rpm's database in their own modules (`features`
//! and `third_party`), next to their dpkg rules.
//!
//! The other PKG checks have no honest rpm counterpart, and are skipped on
//! rpm systems: their pages in `docs/checks/` say why.

pub(super) mod autoremove;
pub(super) mod conflicts;
pub(super) mod deps;
pub(super) mod foreign;
pub(super) mod lock;
pub(super) mod verify;

use doctor_core::rpmdb::{self, RpmFile, RpmPackage};
use doctor_core::{CheckError, Context};

/// The vendor COPR writes for the `@regolith` group's builds.
const REGOLITH_VENDOR: &str = "Fedora Copr - group @regolith";

/// Whether the Regolith COPR built a package.
pub(super) fn is_regolith(package: &RpmPackage) -> bool {
    package.vendor.as_deref() == Some(REGOLITH_VENDOR)
}

/// rpm's database under the root, every installed package in database
/// order, and what rpm recorded of each one's files at the same position.
type Installed = (&'static str, Vec<RpmPackage>, Vec<Vec<RpmFile>>);

/// Reads [`Installed`]; `None` when the root has no rpm database.
fn installed(cx: &Context) -> Result<Option<Installed>, CheckError> {
    let Some(database) = rpmdb::locate(&cx.fs)? else {
        return Ok(None);
    };
    let (packages, files) = rpmdb::read_files(&cx.fs, |_| true)?
        .into_iter()
        .map(|(package, _, files)| (package, files))
        .unzip();
    Ok(Some((database, packages, files)))
}
