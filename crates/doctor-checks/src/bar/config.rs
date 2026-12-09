//! BAR-005: the Wayland bar's configuration, and bars drawn twice.
//!
//! - error (sway): the effective i3status-rs configuration is refused or
//!   missing, provided the shipped sway bar partial is installed or a user
//!   `bar` block starts i3status-rs, and a `bar` block of the sway
//!   configuration starts i3status-rs;
//! - warning: a user partial's `bar { … }` block next to the session's
//!   installed shipped bar partial, so two bars are drawn. The manual fix
//!   lists the `wm.bar.*` resource lines that reproduce the block's
//!   settings departing from the shipped block's.

use doctor_core::fix::{Proposal, Repair};
use doctor_core::i3status_rs::Outcome;
use doctor_core::{CheckError, FixClass, Session, Severity};

use super::{BarConfig, shipped_bar_partial};
use crate::desktop::{Desktop, at, finding};
use crate::wm_view::{Bar, split_words};

/// The bar keywords that resources reproduce, and their resources.
const RESOURCES: [(&str, &str); 8] = [
    ("position", "wm.bar.position"),
    ("mode", "wm.bar.mode"),
    ("font", "wm.bar.font"),
    ("separator_symbol", "wm.bar.separatorchar"),
    ("status_command", "wm.bar.status_command"),
    ("tray_output", "wm.bar.trayoutput"),
    ("strip_workspace_numbers", "wm.bar.stripworkspacenumbers"),
    ("workspace_min_width", "wm.bar.workspace_min_width"),
];

pub(super) fn evaluate(desktop: &mut Desktop<'_>) -> Result<Vec<Proposal>, CheckError> {
    let mut out = Vec::new();
    if desktop.installed(Session::Sway) {
        refused_config(desktop, &mut out)?;
    }
    for session in [Session::I3, Session::Sway] {
        if !desktop.installed(session) || desktop.home().is_none() {
            continue;
        }
        let partial = shipped_bar_partial(session);
        if !desktop.shipped(partial)? {
            continue;
        }
        let config = desktop.wm(session)?;
        let shipped = config
            .bars
            .iter()
            .find(|b| b.place.path == partial)
            .cloned();
        let user_bars: Vec<Bar> = config
            .bars
            .iter()
            .filter(|b| b.place.user)
            .cloned()
            .collect();
        for bar in user_bars {
            let lines = resource_lines(&bar, shipped.as_ref());
            let fix = if lines.is_empty() {
                "Remove the copied bar block; none of its settings departs from the shipped bar."
                    .to_owned()
            } else {
                format!(
                    "Remove the copied bar block and add these lines to ~/.config/regolith3/Xresources instead: {}",
                    lines.join("; ")
                )
            };
            out.push(Proposal {
                finding: finding(
                    BarConfig::ID,
                    Severity::Warning,
                    FixClass::Guided,
                    &[session],
                    format!(
                        "{} defines a second bar next to the shipped bar of {partial}, so two bars are drawn",
                        bar.place.path
                    ),
                    vec![
                        at(&bar.place.path, Some(bar.place.line), "a user bar block"),
                        at(partial, shipped.as_ref().map(|b| b.place.line), "the shipped bar block"),
                    ],
                    fix,
                ),
                repair: Repair::Resources(lines),
            });
        }
    }
    Ok(out)
}

fn refused_config(desktop: &mut Desktop<'_>, out: &mut Vec<Proposal>) -> Result<(), CheckError> {
    let partial = shipped_bar_partial(Session::Sway);
    let shipped = desktop.shipped(partial)?;
    let config_scan = desktop.wm(Session::Sway)?;
    let user_launch = config_scan.bars.iter().filter(|b| b.place.user).find(|b| {
        b.get("status_command")
            .and_then(|s| split_words(&s.value).into_iter().next())
            .is_some_and(|word| word == "i3status-rs" || word.ends_with("/i3status-rs"))
    });
    let user_launch = user_launch.map(|b| b.place.clone());
    if (!shipped && user_launch.is_none()) || !desktop.sway_bar_runs()? {
        return Ok(());
    }
    let config = desktop.sway_bar()?;
    let (message, evidence) = match (config.outcome, &config.refusal) {
        (Outcome::Loaded, _) => return Ok(()),
        (Outcome::Missing, _) => (
            format!(
                "The i3status-rs configuration {} cannot be found, so the sway bar shows one error line",
                config.name
            ),
            at(
                &config.name,
                None,
                "wm.bar.status_config, searched as i3status-rs searches it",
            ),
        ),
        (Outcome::Refused, refusal) => {
            let (path, line, why) = refusal
                .as_ref()
                .map(|r| (r.path.as_str(), r.line, r.message.as_str()))
                .unwrap_or((config.name.as_str(), None, "refused"));
            (
                format!(
                    "i3status-rs refuses the configuration {}: {why}; the sway bar shows one error line and no blocks",
                    config.path.as_deref().unwrap_or(&config.name)
                ),
                at(path, line, why),
            )
        }
    };
    let mut evidence = vec![evidence];
    match user_launch {
        Some(place) => evidence.push(at(
            &place.path,
            Some(place.line),
            "a user bar block starting i3status-rs",
        )),
        None => evidence.push(at(
            partial,
            None,
            "the shipped bar partial starting i3status-rs",
        )),
    }
    out.push(Proposal::manual(finding(
        BarConfig::ID,
        Severity::Error,
        FixClass::Guided,
        &[Session::Sway],
        message,
        evidence,
        "Correct the configuration, or remove wm.bar.status_config to use the shipped one.",
    )));
    Ok(())
}

/// The resource lines reproducing the block's settings that depart from
/// the shipped block's, in the block's order.
fn resource_lines(bar: &Bar, shipped: Option<&Bar>) -> Vec<String> {
    let mut lines = Vec::new();
    for setting in &bar.settings {
        let Some((_, resource)) = RESOURCES.iter().find(|(k, _)| *k == setting.keyword) else {
            continue;
        };
        if shipped
            .and_then(|s| s.get(&setting.keyword))
            .map(|s| &s.value)
            == Some(&setting.value)
        {
            continue;
        }
        let value = match setting.keyword.as_str() {
            "font" => setting
                .value
                .strip_prefix("pango:")
                .unwrap_or(&setting.value),
            _ => &setting.value,
        };
        lines.push(format!("{resource}: {value}"));
    }
    lines
}
