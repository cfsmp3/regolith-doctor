//! The Regolith source: whether the archive publishes each entry's
//! channel and components for the target, and how the upgrade switches
//! each Regolith entry off.
//!
//! The entries are the enabled `deb` entries the apt checks read as
//! Regolith's (a one-line entry apt rejects as malformed takes no part):
//! for publication, the combinations on the current archive host with the
//! `/<family>/<channel>` layout; for the switch-off, those and the
//! combinations on retired Regolith endpoints.

use std::collections::BTreeSet;

use doctor_core::sources::{self, Entry, Format};
use doctor_core::{FsError, RootFs};

use super::{Evidence, How, Kind, Verdict};
use crate::apt::{Layout, Origin, classify};
use crate::data;

/// One-line options python-apt accepts, compared as written (it rejects
/// `ARCH=`); any other makes it call the entry invalid, and the upgrader
/// then renames the file aside.
const ACCEPTED_OPTIONS: [&str; 2] = ["arch", "trusted"];

/// The source verdicts for an upgrade to `to`.
pub(super) fn verdicts(fs: &RootFs, to: &str) -> Result<Vec<Verdict>, FsError> {
    let entries = sources::read_live(fs)?;
    let mut out = Vec::new();
    for entry in entries
        .iter()
        .filter(|e| e.is_enabled() && e.options.malformed.is_none())
    {
        let origins: Vec<(&str, Origin)> = entry
            .deb_combinations()
            .filter_map(|combo| classify(combo.uri).map(|origin| (combo.uri, origin)))
            .collect();
        // Each channel and component of the entry is judged once, however
        // many suites the entry lists.
        let mut judged = BTreeSet::new();
        let mut switched_off = false;
        for (uri, origin) in &origins {
            match origin {
                Origin::Current(Layout::Valid { channel, .. }) => {
                    switched_off = true;
                    for component in &entry.components.value {
                        if judged.insert((channel.as_str(), component.as_str())) {
                            out.extend(no_suite(entry, uri, channel, component, to));
                        }
                    }
                }
                Origin::Retired => switched_off = true,
                Origin::Current(Layout::Invalid) => {}
            }
        }
        if switched_off {
            out.push(source_disabled(entry));
        }
    }
    Ok(out)
}

/// `no-suite` when the archive table has no `to` in the entry's channel,
/// or no such component there.
fn no_suite(entry: &Entry, uri: &str, channel: &str, component: &str, to: &str) -> Option<Verdict> {
    let archive = data::archive();
    if archive.has_component("ubuntu", channel, to, component) {
        return None;
    }
    let available = match archive.series("ubuntu", channel, to) {
        None => format!("the ubuntu/{channel} channel has no `{to}` release"),
        Some([]) => format!("ubuntu/{channel} {to} has only `main`"),
        Some(series) => format!("ubuntu/{channel} {to} has `main` and {}", series.join(", ")),
    };
    let line = match entry.format {
        Format::OneLine => entry.line,
        Format::Deb822 => entry.suites.line,
    };
    let mut verdict = Verdict::new(
        Kind::NoSuite,
        format!(
            "Regolith source {uri} follows `{channel}` with `{component}`, which the Regolith archive does not publish for {to}: {available}"
        ),
    );
    verdict.evidence = vec![Evidence::at(
        &entry.path,
        line,
        format!("{channel} {to} {component}"),
    )];
    Some(verdict)
}

/// `source-disabled` for an enabled Regolith entry.
fn source_disabled(entry: &Entry) -> Verdict {
    let rejected = entry
        .options
        .keys
        .iter()
        .find(|key| !ACCEPTED_OPTIONS.contains(&key.as_str()));
    let (how, message) = match (entry.format, rejected) {
        (Format::OneLine, Some(option)) => (
            How::Renamed,
            format!(
                "the upgrade renames {} to {}.disabled and comments its entries out, because the `{option}=` option keeps it from converting the entry: Regolith updates stop until it is restored",
                entry.path, entry.path
            ),
        ),
        (Format::OneLine, None) => (
            How::EnabledNo,
            format!(
                "the upgrade converts this entry of {} to deb822 and adds `Enabled: no`: Regolith updates stop until it is enabled again for the new release",
                entry.path
            ),
        ),
        (Format::Deb822, _) => (
            How::EnabledNo,
            format!(
                "the upgrade adds `Enabled: no` to this stanza of {}, keeping its suite: Regolith updates stop until it is enabled again for the new release",
                entry.path
            ),
        ),
    };
    let mut verdict = Verdict::new(Kind::SourceDisabled, message);
    verdict.how = Some(how);
    let note = match how {
        How::Renamed => "renamed",
        How::EnabledNo => "enabled-no",
    };
    verdict.evidence = vec![Evidence::at(&entry.path, entry.line, note)];
    verdict
}
