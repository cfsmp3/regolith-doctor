//! PORT-002: the desktop portal does not answer.

use doctor_core::fix::Proposal;
use doctor_core::probe::BUS_PORTAL;
use doctor_core::probe::view::{self, ColorScheme};
use doctor_core::{CheckError, Severity};

use super::{Live, PortalAnswers, probe};

/// The portal frontend's package.
const PACKAGE: &str = "xdg-desktop-portal";

/// The interface file dialogs use.
const FILE_CHOOSER: &str = "org.freedesktop.portal.FileChooser";

pub(crate) fn answers(live: &Live<'_>) -> Result<Vec<Proposal>, CheckError> {
    let packages = doctor_core::installed::read_database(&live.cx.fs)?.unwrap_or_default();
    if !packages
        .iter()
        .any(|p| p.name == PACKAGE && p.is_installed())
    {
        return Ok(Vec::new());
    }
    let Some(portal) = view::portal(live.probes) else {
        return Ok(Vec::new());
    };
    let mut found = Vec::new();
    let mut add = |message: String, note: String| {
        found.push(Proposal::manual(
            live.finding(PortalAnswers::ID, Severity::Error, message)
                .with_evidence(probe(BUS_PORTAL, note))
                .with_fix(
                    PortalAnswers::FIX_CLASS,
                    "Check that xdg-desktop-portal and a Regolith portal backend run in the session (`systemctl --user status xdg-desktop-portal`). Report-only: nothing is changed.",
                ),
        ));
    };
    if portal.owner.is_none() && !portal.activatable {
        add(
            "org.freedesktop.portal.Desktop has no owner and cannot be activated, so file dialogs and dark mode do not reach sandboxed and GTK4 applications".to_owned(),
            "no owner; not activatable".to_owned(),
        );
        return Ok(found);
    }
    match &portal.color_scheme {
        Some(ColorScheme::Error { name, message }) => add(
            "reading color-scheme through the portal's Settings interface fails, so dark mode does not reach GTK4 and sandboxed applications".to_owned(),
            format!("ReadOne(org.freedesktop.appearance, color-scheme): {name}: {message}"),
        ),
        Some(ColorScheme::Timeout) => add(
            "the portal does not answer a Settings read in time, so dark mode does not reach GTK4 and sandboxed applications".to_owned(),
            "ReadOne(org.freedesktop.appearance, color-scheme): timeout".to_owned(),
        ),
        Some(ColorScheme::Value(_)) | None => {}
    }
    if let Some(interfaces) = &portal.interfaces {
        if !interfaces.iter().any(|i| i == FILE_CHOOSER) {
            add(
                format!(
                    "the portal does not offer {FILE_CHOOSER}, so file dialogs of sandboxed applications do not open"
                ),
                format!("interfaces: {}", super::list(interfaces)),
            );
        }
    }
    Ok(found)
}
