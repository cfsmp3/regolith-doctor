//! The rpm counterparts of the PKG checks, from rpm's database and dnf's
//! state, for Fedora:
//!
//! - PKG-002: core Regolith packages `dnf autoremove` would remove, from
//!   dnf5's install reasons ([`autoremove`]);
//! - PKG-003: Regolith packages dnf's versionlock holds ([`lock`]);
//! - PKG-007: files of Regolith packages that `rpm -V` would report as
//!   missing or changed, and configuration rpm set aside on an update
//!   ([`verify`]);
//! - PKG-008: installed versions with a known bug, by upstream version
//!   (in `tables`);
//! - PKG-012, which has no dpkg counterpart: Regolith packages another
//!   COPR or source built, known by name ([`foreign`]).
//!
//! A *Regolith package* on an rpm system is one the Regolith COPR built:
//! COPR writes `Fedora Copr - group @regolith` as the vendor of every
//! package of the `@regolith` group's projects. Package names play no part
//! in that, as the version suffix alone tells a Regolith package on dpkg
//! systems.
//!
//! The other PKG checks have no honest rpm counterpart, and are skipped on
//! rpm systems: their pages in `docs/checks/` say why.

pub(super) mod autoremove;
pub(super) mod foreign;
pub(super) mod lock;
pub(super) mod verify;

use doctor_core::rpmdb::RpmPackage;

/// The vendor COPR writes for the `@regolith` group's builds.
const REGOLITH_VENDOR: &str = "Fedora Copr - group @regolith";

/// Whether the Regolith COPR built a package.
pub(super) fn is_regolith(package: &RpmPackage) -> bool {
    package.vendor.as_deref() == Some(REGOLITH_VENDOR)
}
