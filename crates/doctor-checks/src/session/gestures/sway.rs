//! User swipe bindings and the packaged launcher styling.

use doctor_core::{Evidence, Finding, Severity};

use super::model::{Gestures, SWAY_PARTIAL, shipped};
use super::{Check, at, origin, report};
use crate::session::SWAY;

pub(super) fn run(model: &Gestures) -> Vec<Finding> {
    if !model.sway.installed || !model.sway_package {
        return Vec::new();
    }
    let mut findings = Vec::new();
    if model.sway_partial_loaded {
        let packaged = shipped()
            .filter_map(|(swipe, _)| {
                model
                    .sway_bindings
                    .iter()
                    .rposition(|binding| binding.packaged && binding.exact_default(&swipe))
                    .map(|index| (swipe, index))
            })
            .collect::<Vec<_>>();
        for (index, binding) in model
            .sway_bindings
            .iter()
            .enumerate()
            .filter(|(_, binding)| binding.home)
        {
            let overridden = packaged
                .iter()
                .filter(|(swipe, packaged_index)| binding.supplants(swipe, index > *packaged_index))
                .map(|(swipe, _)| swipe)
                .collect::<Vec<_>>();
            let (kind, severity, message, swipes) = if overridden.is_empty() {
                (
                    "no-effect",
                    Severity::Info,
                    "The packaged exact swipe bindings take precedence over this home binding in the sway session",
                    packaged
                        .iter()
                        .map(|(swipe, _)| swipe)
                        .filter(|swipe| binding.ineffective(swipe))
                        .collect::<Vec<_>>(),
                )
            } else {
                (
                    "overridden",
                    Severity::Warning,
                    "A home swipe binding supersedes the packaged bindings in the sway session",
                    overridden,
                )
            };
            if !swipes.is_empty() {
                findings.push(report(
                    Check::Sway.id(),
                    severity,
                    SWAY,
                    kind,
                    message.to_owned(),
                    std::iter::once(origin(&binding.origin)).chain(
                        swipes
                            .into_iter()
                            .map(|swipe| Evidence::default().with_note(swipe.label())),
                    ),
                ));
            }
        }
    }
    if !model.sway_look_missing.is_empty() {
        findings.push(report(
            Check::Sway.id(),
            Severity::Info,
            SWAY,
            "no-look",
            "The sway session opens ilia swipe launchers without the stylesheet the i3 session supplies".to_owned(),
            std::iter::once(Evidence::file(SWAY_PARTIAL)).chain(
                model.sway_look_missing.iter().map(|&line| {
                    at(SWAY_PARTIAL, Some(line)).with_note("Missing -t $ilia.stylesheet")
                }),
            ),
        ));
    }
    findings
}
