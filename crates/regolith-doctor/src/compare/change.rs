//! The change model of `compare`: areas, changes, skipped items, their
//! fixed orders and the per-area summary.

use std::cmp::Ordering;

use clap::ValueEnum;
use doctor_core::Session;
use serde::ser::SerializeMap;
use serde::{Serialize, Serializer};
use serde_json::Value;

/// An area of the comparison, in report order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, ValueEnum, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum CompareArea {
    /// Distribution release, Regolith series, installed sessions.
    System,
    /// The installed package set.
    Packages,
    /// Apt source entries.
    Sources,
    /// Effective Xresources per session.
    Keys,
    /// Effective GSettings per session.
    Settings,
    /// How each session is put together.
    Session,
    /// The doctor's own findings.
    Findings,
    /// What the running session reports.
    Live,
}

impl CompareArea {
    /// Every area, in report order.
    pub const ALL: [CompareArea; 8] = [
        CompareArea::System,
        CompareArea::Packages,
        CompareArea::Sources,
        CompareArea::Keys,
        CompareArea::Settings,
        CompareArea::Session,
        CompareArea::Findings,
        CompareArea::Live,
    ];

    /// The area's name, as in the JSON document.
    pub fn name(self) -> &'static str {
        match self {
            CompareArea::System => "system",
            CompareArea::Packages => "packages",
            CompareArea::Sources => "sources",
            CompareArea::Keys => "keys",
            CompareArea::Settings => "settings",
            CompareArea::Session => "session",
            CompareArea::Findings => "findings",
            CompareArea::Live => "live",
        }
    }

    /// The area's change kinds, in the order changes of one key sort.
    pub fn kinds(self) -> &'static [&'static str] {
        match self {
            CompareArea::System => &["added", "removed", "changed"],
            CompareArea::Packages => &[
                "added",
                "removed",
                "upgraded",
                "downgraded",
                "state",
                "hold",
                "auto",
            ],
            CompareArea::Sources => &[
                "added",
                "removed",
                "enabled",
                "disabled",
                "components",
                "options",
            ],
            CompareArea::Keys => &["value", "origin", "readers", "look"],
            CompareArea::Settings => &["added", "removed", "value", "origin"],
            CompareArea::Session => &["added", "removed", "started", "value", "origin"],
            CompareArea::Findings => &["new", "resolved", "changed"],
            CompareArea::Live => &["added", "removed", "changed", "value"],
        }
    }

    /// Whether the area compares files, and so needs a root on both sides;
    /// otherwise it needs session data on both sides.
    pub fn needs_root(self) -> bool {
        self != CompareArea::Live
    }

    fn kind_position(self, kind: &str) -> usize {
        self.kinds()
            .iter()
            .position(|k| *k == kind)
            .unwrap_or(usize::MAX)
    }
}

/// One change between the two sides.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Change {
    /// The area.
    pub area: CompareArea,
    /// One of the area's kinds.
    pub kind: &'static str,
    /// What changed, in the area's key form.
    pub key: String,
    /// The session a per-session change is about.
    pub session: Option<Session>,
    /// The "before" side's value; `null` where it has nothing.
    pub before: Value,
    /// The "after" side's value; `null` where it has nothing.
    pub after: Value,
    /// The sessions the change touches, for `--session`: its own session,
    /// or a finding's sessions; empty when it is about no session.
    #[serde(skip)]
    pub touches: Vec<Session>,
}

impl Change {
    /// A change about no session in particular.
    pub fn new(
        area: CompareArea,
        kind: &'static str,
        key: impl Into<String>,
        before: Value,
        after: Value,
    ) -> Change {
        Change {
            area,
            kind,
            key: key.into(),
            session: None,
            before,
            after,
            touches: Vec::new(),
        }
    }

    /// The same change, about one session.
    pub fn in_session(mut self, session: Session) -> Change {
        self.session = Some(session);
        self.touches = vec![session];
        self
    }

    /// Whether `--session` shows the change: one touching the selected
    /// session, or no session at all.
    pub fn shown_for(&self, selected: Option<Session>) -> bool {
        selected.is_none_or(|s| self.touches.is_empty() || self.touches.contains(&s))
    }
}

/// Sorts changes by area, key (byte order), session (`null`, `i3`,
/// `sway`), the kind's position in the area's kind list, then the JSON
/// text of `before` and of `after`.
pub fn sort(changes: &mut [Change]) {
    changes.sort_by_cached_key(|c| {
        (
            c.area,
            c.key.clone().into_bytes(),
            c.session,
            c.area.kind_position(c.kind),
            c.before.to_string(),
            c.after.to_string(),
        )
    });
}

/// Why an area, a check or a probe took no part.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Skipped {
    /// The area; `null` for the home.
    pub area: Option<CompareArea>,
    /// The check that took no part (findings).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub check: Option<String>,
    /// The probe whose items are unknown (live).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub probe: Option<String>,
    /// Why.
    pub reason: String,
}

impl Skipped {
    /// An area whose needs are not met, or the home.
    pub fn area(area: Option<CompareArea>, reason: &str) -> Skipped {
        Skipped {
            area,
            check: None,
            probe: None,
            reason: reason.to_owned(),
        }
    }
}

impl Ord for Skipped {
    /// By area (`null` first), then by the remaining members in byte order.
    fn cmp(&self, other: &Self) -> Ordering {
        (&self.area, &self.check, &self.probe, &self.reason).cmp(&(
            &other.area,
            &other.check,
            &other.probe,
            &other.reason,
        ))
    }
}

impl PartialOrd for Skipped {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// The count of changes per area and kind, with the persisting findings.
#[derive(Debug, Default)]
pub struct Summary {
    counts: Vec<(CompareArea, Vec<(&'static str, usize)>)>,
    persisting: Option<usize>,
}

impl Summary {
    /// Counts sorted changes. `persisting` is `None` when the findings
    /// area was not compared.
    pub fn new(changes: &[Change], persisting: Option<usize>) -> Summary {
        let mut counts = Vec::new();
        for area in CompareArea::ALL {
            let kinds: Vec<(&'static str, usize)> = area
                .kinds()
                .iter()
                .map(|kind| {
                    let n = changes
                        .iter()
                        .filter(|c| c.area == area && c.kind == *kind)
                        .count();
                    (*kind, n)
                })
                .filter(|(_, n)| *n > 0)
                .collect();
            let findings = area == CompareArea::Findings && persisting.is_some();
            if !kinds.is_empty() || findings {
                counts.push((area, kinds));
            }
        }
        Summary { counts, persisting }
    }

    /// The total number of changes.
    pub fn total(&self) -> usize {
        self.counts
            .iter()
            .flat_map(|(_, kinds)| kinds.iter().map(|(_, n)| n))
            .sum()
    }

    /// The persisting findings, when the findings area was compared.
    pub fn persisting(&self) -> Option<usize> {
        self.persisting
    }

    /// `area: kind n, kind n` for each area with changes.
    pub fn describe(&self) -> Vec<String> {
        self.counts
            .iter()
            .filter(|(_, kinds)| !kinds.is_empty())
            .map(|(area, kinds)| {
                let parts: Vec<String> = kinds.iter().map(|(k, n)| format!("{k} {n}")).collect();
                format!("{}: {}", area.name(), parts.join(", "))
            })
            .collect()
    }
}

/// The kinds of one area, in kind order, then `persisting` for findings.
struct AreaCounts<'a> {
    area: CompareArea,
    kinds: &'a [(&'static str, usize)],
    persisting: Option<usize>,
}

impl Serialize for AreaCounts<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        for (kind, n) in self.kinds {
            map.serialize_entry(kind, n)?;
        }
        if self.area == CompareArea::Findings {
            if let Some(n) = self.persisting {
                map.serialize_entry("persisting", &n)?;
            }
        }
        map.end()
    }
}

impl Serialize for Summary {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(self.counts.len()))?;
        for (area, kinds) in &self.counts {
            map.serialize_entry(
                area.name(),
                &AreaCounts {
                    area: *area,
                    kinds,
                    persisting: self.persisting,
                },
            )?;
        }
        map.end()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn change(
        area: CompareArea,
        kind: &'static str,
        key: &str,
        session: Option<Session>,
    ) -> Change {
        let c = Change::new(area, kind, key, Value::Null, json!(1));
        match session {
            Some(s) => c.in_session(s),
            None => c,
        }
    }

    #[test]
    fn changes_sort_by_area_key_session_kind_then_values() {
        let mut changes = vec![
            change(CompareArea::Keys, "readers", "a", Some(Session::Sway)),
            change(CompareArea::Keys, "value", "a", Some(Session::Sway)),
            change(CompareArea::Keys, "value", "a", Some(Session::I3)),
            change(CompareArea::Packages, "auto", "b", None),
            change(CompareArea::Packages, "upgraded", "b", None),
            change(CompareArea::Packages, "added", "B", None),
            change(CompareArea::System, "changed", "regolith", None),
        ];
        sort(&mut changes);
        let order: Vec<(&str, &str, Option<Session>)> = changes
            .iter()
            .map(|c| (c.area.name(), c.kind, c.session))
            .collect();
        assert_eq!(
            order,
            [
                ("system", "changed", None),
                ("packages", "added", None),
                ("packages", "upgraded", None),
                ("packages", "auto", None),
                ("keys", "value", Some(Session::I3)),
                ("keys", "value", Some(Session::Sway)),
                ("keys", "readers", Some(Session::Sway)),
            ]
        );
    }

    #[test]
    fn session_filter_keeps_changes_about_no_session_or_both() {
        let mut both = change(CompareArea::Findings, "new", "SES-001", None);
        both.touches = vec![Session::I3, Session::Sway];
        let sway = change(CompareArea::Keys, "value", "k", Some(Session::Sway));
        let none = change(CompareArea::Packages, "added", "p", None);
        assert!(both.shown_for(Some(Session::I3)));
        assert!(!sway.shown_for(Some(Session::I3)));
        assert!(sway.shown_for(None));
        assert!(none.shown_for(Some(Session::Sway)));
    }

    #[test]
    fn summary_follows_area_and_kind_order() {
        let mut changes = vec![
            change(CompareArea::Packages, "upgraded", "a", None),
            change(CompareArea::Packages, "added", "b", None),
            change(CompareArea::Packages, "upgraded", "c", None),
        ];
        sort(&mut changes);
        let summary = Summary::new(&changes, Some(4));
        assert_eq!(
            serde_json::to_string(&summary).unwrap(),
            r#"{"packages":{"added":1,"upgraded":2},"findings":{"persisting":4}}"#
        );
        assert_eq!(summary.total(), 3);
        // Findings changes without a persisting count (the findings area
        // always has one when it was compared) give their kinds alone.
        let findings = [change(CompareArea::Findings, "new", "APT-001", None)];
        assert_eq!(
            serde_json::to_string(&Summary::new(&findings, None)).unwrap(),
            r#"{"findings":{"new":1}}"#
        );
    }

    #[test]
    fn skipped_items_sort_with_the_home_first() {
        let mut items = vec![
            Skipped::area(Some(CompareArea::Live), "needs-session"),
            Skipped {
                area: Some(CompareArea::Findings),
                check: Some("DISP-003".into()),
                probe: None,
                reason: "needs-session".into(),
            },
            Skipped::area(None, "no-home"),
            Skipped {
                area: Some(CompareArea::Findings),
                check: Some("BAR-004".into()),
                probe: None,
                reason: "needs-session".into(),
            },
        ];
        items.sort();
        let text = serde_json::to_string(&items).unwrap();
        assert_eq!(
            text,
            r#"[{"area":null,"reason":"no-home"},{"area":"findings","check":"BAR-004","reason":"needs-session"},{"area":"findings","check":"DISP-003","reason":"needs-session"},{"area":"live","reason":"needs-session"}]"#
        );
    }
}
