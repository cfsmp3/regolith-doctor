//! The checks of regolith-doctor.
//!
//! Each area has a module; each check is a type implementing
//! [`doctor_core::Check`]. [`registry`] returns every implemented check.
//! [`docs`] holds the text of `docs/checks/<ID>.md` for every catalogued
//! check, implemented or not, for the `explain` command.

pub mod apt;
pub mod data;
pub mod docs;
pub mod env;
pub mod live;
pub mod pkg;
pub mod session;
pub mod settings;
pub mod wm;
pub mod xres;

use doctor_core::Registry;

/// A registry with every implemented check.
pub fn registry() -> Registry {
    let mut registry = Registry::new();
    registry.register(Box::new(env::UnsupportedPlatform));
    for check in apt::checks()
        .into_iter()
        .chain(pkg::checks())
        .chain(settings::checks())
        .chain(session::checks())
        .chain(live::checks())
        .chain(xres::checks())
        .chain(wm::checks())
    {
        registry.register(check);
    }
    registry
}
