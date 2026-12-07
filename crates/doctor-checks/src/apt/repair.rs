//! The file edits of the apt source fixes.
//!
//! Several fixes move an entry to the codename the checks expect for the
//! system. The entry's components are then chosen again from the archive
//! table in `data/archive.toml` ([`component_for`]): `main` stays `main`, a
//! series the archive has for the new codename stays, and any other series
//! becomes the oldest one the archive has for that codename that is not
//! older, or `main` when there is none.

use doctor_core::edit::sources::{Field, SourceOp};
use doctor_core::fix::{Edit, FileEdit, Reason, Repair};
use doctor_core::sources::{Entry, Format};
use doctor_core::{CheckError, Context};

use super::series::installed_series;
use super::system::System;
use super::{Origin, classify};
use crate::data::{self, series_number};

/// What the fixes need to know beyond what the checks read.
#[derive(Debug, Clone, Default)]
pub(super) struct Facts {
    /// The system, from `os-release`.
    pub system: Option<System>,
    /// The installed series, from `/etc/regolith/version`.
    pub installed: Option<(u32, u32)>,
}

impl Facts {
    /// Reads `os-release` and `/etc/regolith/version`.
    pub fn read(cx: &Context) -> Result<Facts, CheckError> {
        Ok(Facts {
            system: System::read(cx)?,
            installed: installed_series(cx)?,
        })
    }

    /// The system's family and expected codename, when both are known.
    pub fn target(&self) -> Option<(&'static str, &str)> {
        let system = self.system.as_ref()?;
        Some((system.family, system.expected.as_deref()?))
    }
}

/// A `vX.Y` component's series.
fn series_of(component: &str) -> Option<(u32, u32)> {
    component.strip_prefix('v').and_then(series_number)
}

/// The oldest series the archive lists for a dist that is not older than
/// `series`.
fn oldest_not_older(
    family: &str,
    channel: &str,
    codename: &str,
    series: (u32, u32),
) -> Option<String> {
    data::archive()
        .series(family, channel, codename)
        .unwrap_or_default()
        .iter()
        .filter(|s| series_of(s).is_some_and(|listed| listed >= series))
        .min_by_key(|s| series_of(s))
        .cloned()
}

/// The component an entry's `component` becomes when the entry moves to
/// `codename` on `family` and `channel`.
pub(super) fn component_for(
    family: &str,
    channel: &str,
    codename: &str,
    component: &str,
) -> String {
    let archive = data::archive();
    let Some(series) = series_of(component) else {
        // `main`, and anything that is not a series, stays.
        return component.to_owned();
    };
    if archive.has_component(family, channel, codename, component) {
        return component.to_owned();
    }
    oldest_not_older(family, channel, codename, series).unwrap_or_else(|| "main".to_owned())
}

/// The ops that move one suite of an entry to `codename`, with its
/// components chosen again for `family` and `channel` when those are
/// known.
pub(super) fn move_to(
    entry: &Entry,
    suite: &str,
    layout: Option<(&str, &str)>,
    codename: &str,
) -> Vec<SourceOp> {
    let mut ops = Vec::new();
    if suite != codename {
        ops.push(SourceOp::Replace {
            field: Field::Suites,
            from: suite.to_owned(),
            to: codename.to_owned(),
        });
    }
    if let Some((family, channel)) = layout {
        for component in &entry.components.value {
            let chosen = component_for(family, channel, codename, component);
            if chosen != *component {
                ops.push(SourceOp::Replace {
                    field: Field::Components,
                    from: component.clone(),
                    to: chosen,
                });
            }
        }
    }
    ops
}

/// The single component an entry moved off a retired host gets: the
/// installed series when the stable channel has it for `codename`, else the
/// oldest series it has that is not older, else `main` (also when the
/// installed series is not known).
pub(super) fn retired_component(
    family: &str,
    codename: &str,
    installed: Option<(u32, u32)>,
) -> String {
    installed
        .and_then(|series| oldest_not_older(family, "stable", codename, series))
        .unwrap_or_else(|| "main".to_owned())
}

/// `uri` with its path replaced by `/<family>/<channel>`; the scheme, user
/// information, host and port stay as written.
pub(super) fn with_path(uri: &str, family: &str, channel: &str) -> String {
    let authority_start = uri.find("://").map_or(0, |i| i + 3);
    let path_start = uri[authority_start..]
        .find(['/', '?', '#'])
        .map_or(uri.len(), |i| authority_start + i);
    format!("{}/{family}/{channel}", &uri[..path_start])
}

/// The channel an entry off the archive layout keeps: the second part of
/// its path when that is one of the archive's channels, else `stable`.
pub(super) fn channel_of(uri: &str) -> String {
    let channels = &data::archive().channels;
    let path = super::origin::parse_http(uri)
        .map(|u| u.path)
        .unwrap_or_default();
    path.split('/')
        .filter(|p| !p.is_empty())
        .nth(1)
        .filter(|c| channels.iter().any(|known| known == c))
        .unwrap_or("stable")
        .to_owned()
}

/// The repair that makes `ops` on one entry. A deb822 stanza that also
/// holds a URI that is not Regolith's is left alone when the ops reach
/// beyond the `URIs` field, since they would rewrite that URI's entries
/// too.
pub(super) fn entry_repair(entry: &Entry, ops: Vec<SourceOp>) -> Repair {
    if ops.is_empty() {
        return Repair::None;
    }
    let only_uris = ops.iter().all(|op| {
        matches!(
            op,
            SourceOp::Replace {
                field: Field::Uris,
                ..
            }
        )
    });
    let shared = entry.format == Format::Deb822
        && entry.uris.value.iter().any(|uri| classify(uri).is_none());
    if shared && !only_uris {
        return Repair::Refused(Reason::SharedStanza);
    }
    Repair::Edits(vec![FileEdit {
        path: entry.path.clone(),
        edit: Edit::Source {
            format: entry.format,
            line: entry.line,
            ops,
        },
    }])
}

/// The archive family and channel of a current-archive entry on the
/// archive layout.
pub(super) fn layout_of(origin: &Origin) -> Option<(&str, &str)> {
    match origin {
        Origin::Current(super::Layout::Valid { family, channel }) => {
            Some((family.as_str(), channel.as_str()))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn components_follow_the_new_codename() {
        assert_eq!(
            component_for("ubuntu", "stable", "resolute", "main"),
            "main"
        );
        assert_eq!(
            component_for("ubuntu", "stable", "resolute", "v3.5"),
            "v3.5"
        );
        assert_eq!(
            component_for("ubuntu", "stable", "resolute", "v3.4"),
            "v3.5"
        );
        assert_eq!(component_for("ubuntu", "stable", "noble", "v3.1"), "v3.2");
        assert_eq!(component_for("ubuntu", "stable", "plucky", "v3.5"), "main");
        assert_eq!(component_for("ubuntu", "testing", "noble", "v3.5"), "main");
        assert_eq!(component_for("debian", "stable", "trixie", "v3.2"), "v3.4");
        assert_eq!(
            component_for("ubuntu", "stable", "resolute", "extra"),
            "extra"
        );
    }

    #[test]
    fn retired_entries_take_the_installed_series() {
        assert_eq!(retired_component("ubuntu", "noble", Some((3, 4))), "v3.4");
        assert_eq!(
            retired_component("ubuntu", "resolute", Some((3, 4))),
            "v3.5"
        );
        assert_eq!(retired_component("ubuntu", "plucky", Some((3, 5))), "main");
        assert_eq!(retired_component("ubuntu", "resolute", None), "main");
    }

    #[test]
    fn uri_paths_and_channels() {
        assert_eq!(
            with_path(
                "https://archive.regolith-desktop.com/debian/testing/",
                "ubuntu",
                "testing"
            ),
            "https://archive.regolith-desktop.com/ubuntu/testing"
        );
        assert_eq!(
            with_path(
                "HTTP://user@Archive.Regolith-Desktop.COM:80",
                "ubuntu",
                "stable"
            ),
            "HTTP://user@Archive.Regolith-Desktop.COM:80/ubuntu/stable"
        );
        assert_eq!(
            channel_of("https://archive.regolith-desktop.com/ubuntu"),
            "stable"
        );
        assert_eq!(
            channel_of("https://archive.regolith-desktop.com/fedora/unstable"),
            "unstable"
        );
        assert_eq!(
            channel_of("https://archive.regolith-desktop.com/ubuntu/Stable"),
            "stable"
        );
        assert_eq!(
            channel_of("https://archive.regolith-desktop.com//ubuntu/testing/x"),
            "testing"
        );
    }

    #[test]
    fn a_component_the_new_codename_has_stays_and_no_ops_make_no_repair() {
        let entries = doctor_core::sources::parse(
            "/etc/apt/sources.list.d/r.list",
            doctor_core::sources::Format::OneLine,
            "deb https://archive.regolith-desktop.com/ubuntu/stable jammy v3.5\n",
        );
        assert_eq!(
            move_to(&entries[0], "jammy", Some(("ubuntu", "stable")), "noble"),
            [SourceOp::Replace {
                field: Field::Suites,
                from: "jammy".to_owned(),
                to: "noble".to_owned(),
            }]
        );
        // Without the archive layout the components are not chosen again.
        assert_eq!(move_to(&entries[0], "jammy", None, "jammy"), []);
        assert_eq!(entry_repair(&entries[0], Vec::new()), Repair::None);
        assert_eq!(layout_of(&Origin::Retired), None);
    }
}
