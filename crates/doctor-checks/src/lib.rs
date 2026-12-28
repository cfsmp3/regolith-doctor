//! The checks of regolith-doctor.
//!
//! Each area has a module; each check is a type implementing
//! [`doctor_core::Check`]. [`registry`] returns every implemented check.
//! [`docs`] holds the text of `docs/checks/<ID>.md` for every catalogued
//! check, implemented or not, for the `explain` command. [`upgrade`] is
//! not a check: it forecasts a release upgrade for `upgrade-check`.
//!
//! The bar, display and keyboard checks read one model of the desktop,
//! loaded once per check run; [`bar`] and [`keyboard`] also give the `bar`
//! and `keyboard` commands what they show.

mod a11y;
pub mod apt;
mod audio;
pub mod bar;
mod compositor_exec;
pub mod data;
mod desktop;
pub mod display;
pub mod dnf;
pub mod docs;
pub mod env;
mod exit;
mod input;
pub mod keyboard;
pub mod live;
pub mod look;
mod media;
mod mon;
mod offer;
mod packager;
pub mod pkg;
pub mod power;
pub mod programs;
pub mod session;
pub mod settings;
#[cfg(test)]
mod shown;
mod start;
mod text;
pub mod upgrade;
pub mod wm;
mod wm_view;
pub mod xres;

use doctor_core::Registry;

/// A registry with every implemented check.
pub fn registry() -> Registry {
    let mut registry = Registry::new();
    registry.register(Box::new(env::UnsupportedPlatform));
    for check in a11y::checks()
        .into_iter()
        .chain(apt::checks())
        .chain(audio::checks())
        .chain(dnf::checks())
        .chain(pkg::checks())
        .chain(settings::checks())
        .chain(power::checks())
        .chain(exit::checks())
        .chain(look::checks())
        .chain(media::checks())
        .chain(mon::checks())
        .chain(session::checks())
        .chain(input::checks())
        .chain(input::devices::checks())
        .chain(live::checks())
        .chain(xres::checks())
        .chain(wm::checks())
        .chain(bar::checks())
        .chain(bar::program_checks())
        .chain(display::checks())
        .chain(keyboard::checks())
        .chain(keyboard::remap_checks())
        .chain(programs::checks())
        .chain(start::checks())
    {
        registry.register(check);
    }
    registry
}
