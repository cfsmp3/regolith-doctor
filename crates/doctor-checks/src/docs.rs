//! Text of `docs/checks/<ID>.md` for every catalogued check, compiled in for
//! the `explain` command. Adding a check means adding its file and a line
//! here; a test keeps the list and the directory in sync.

use doctor_core::CheckId;

macro_rules! docs {
    ($($id:literal),* $(,)?) => {
        /// `(id, markdown)` for every documented check, sorted by id.
        const DOCS: &[(&str, &str)] = &[
            $(($id, include_str!(concat!("../../../docs/checks/", $id, ".md"))),)*
        ];
    };
}

docs![
    "A11Y-001",
    "A11Y-002",
    "A11Y-003",
    "A11Y-004",
    "A11Y-005",
    "APT-001",
    "APT-002",
    "APT-003",
    "APT-004",
    "APT-005",
    "APT-006",
    "APT-007",
    "APT-008",
    "APT-009",
    "APT-010",
    "APT-011",
    "APT-012",
    "APT-013",
    "APT-014",
    "APT-015",
    "AUD-001",
    "AUD-002",
    "AUD-003",
    "AUD-004",
    "AUD-005",
    "AUTO-001",
    "AUTO-002",
    "AUTO-003",
    "BAR-001",
    "BAR-002",
    "BAR-003",
    "BAR-004",
    "BAR-005",
    "BAR-006",
    "BAR-007",
    "BAR-008",
    "BAR-009",
    "BAR-010",
    "BAR-011",
    "BAR-012",
    "BAR-013",
    "BAR-014",
    "BAR-015",
    "CAP-001",
    "CAP-002",
    "CAP-003",
    "CAP-004",
    "CAP-005",
    "CAP-006",
    "CAP-007",
    "CAP-008",
    "CFG-001",
    "CFG-002",
    "CFG-003",
    "CFG-004",
    "CFG-005",
    "CFG-006",
    "CFG-007",
    "CFG-008",
    "CFG-009",
    "CFG-010",
    "CFG-011",
    "CFG-012",
    "CFG-013",
    "CFG-014",
    "CFG-015",
    "CFG-016",
    "CFG-017",
    "CFG-018",
    "CFG-019",
    "CFG-020",
    "CFG-021",
    "CFG-022",
    "CFG-023",
    "CFG-024",
    "CFG-025",
    "CFG-026",
    "CFG-027",
    "CFG-028",
    "COMP-001",
    "COMP-002",
    "COMP-003",
    "COMP-004",
    "COMP-005",
    "COMP-006",
    "COMP-007",
    "COMP-008",
    "DISP-001",
    "DISP-002",
    "DISP-003",
    "DISP-004",
    "DISP-005",
    "DISP-006",
    "DISP-007",
    "DISP-008",
    "DISP-009",
    "DISP-010",
    "DISP-011",
    "DISP-012",
    "DISP-013",
    "DISP-014",
    "DISP-015",
    "DISP-016",
    "DISP-017",
    "DISP-018",
    "DISP-019",
    "DISP-020",
    "DISP-021",
    "DISP-022",
    "DISP-023",
    "DISP-024",
    "DNF-001",
    "DNF-002",
    "DNF-003",
    "DNF-004",
    "DNF-005",
    "DNF-006",
    "ENV-001",
    "EXIT-001",
    "EXIT-002",
    "EXIT-003",
    "EXIT-004",
    "EXIT-005",
    "FLAT-001",
    "FLAT-002",
    "FLAT-003",
    "FLAT-004",
    "GPU-001",
    "GPU-002",
    "GPU-003",
    "GPU-004",
    "INPUT-001",
    "INPUT-002",
    "INPUT-003",
    "INPUT-004",
    "INPUT-005",
    "INPUT-006",
    "INPUT-007",
    "INPUT-008",
    "INPUT-009",
    "INPUT-010",
    "INPUT-011",
    "INPUT-012",
    "INPUT-013",
    "KBD-001",
    "KBD-002",
    "KBD-003",
    "KBD-004",
    "KBD-005",
    "KBD-006",
    "KBD-007",
    "KBD-008",
    "KBD-009",
    "KBD-010",
    "KBD-011",
    "KBD-012",
    "KBD-013",
    "KBD-014",
    "KBD-015",
    "LNCH-001",
    "LNCH-002",
    "LNCH-003",
    "LNCH-004",
    "LNCH-005",
    "LNCH-006",
    "LNCH-007",
    "LNCH-008",
    "LNCH-009",
    "LNCH-010",
    "LNCH-011",
    "LNCH-012",
    "LNCH-013",
    "LOC-001",
    "LOC-002",
    "LOC-003",
    "LOC-004",
    "LOOK-001",
    "LOOK-002",
    "LOOK-003",
    "LOOK-004",
    "LOOK-005",
    "LOOK-006",
    "LOOK-007",
    "LOOK-009",
    "LOOK-010",
    "LOOK-011",
    "LOOK-012",
    "MEDIA-001",
    "MEDIA-002",
    "MEDIA-003",
    "MEDIA-004",
    "MON-001",
    "MON-002",
    "MON-003",
    "MON-004",
    "MON-005",
    "NOTIF-001",
    "NOTIF-002",
    "NOTIF-003",
    "NOTIF-004",
    "NOTIF-005",
    "PKG-001",
    "PKG-002",
    "PKG-003",
    "PKG-004",
    "PKG-005",
    "PKG-006",
    "PKG-007",
    "PKG-008",
    "PKG-009",
    "PKG-010",
    "PKG-011",
    "PKG-012",
    "PKG-013",
    "PORT-001",
    "PORT-002",
    "PORT-003",
    "PORT-004",
    "PORT-005",
    "PWR-001",
    "PWR-002",
    "PWR-003",
    "PWR-004",
    "PWR-005",
    "PWR-006",
    "PWR-007",
    "PWR-008",
    "PWR-009",
    "PWR-010",
    "PWR-011",
    "PWR-012",
    "PWR-013",
    "PWR-014",
    "PWR-015",
    "PWR-016",
    "PWR-017",
    "PWR-018",
    "PWR-019",
    "PWR-020",
    "PWR-021",
    "PWR-022",
    "PWR-023",
    "PWR-024",
    "PWR-025",
    "SES-001",
    "SES-002",
    "SES-003",
    "SES-004",
    "SES-005",
    "SES-006",
    "SES-007",
    "SES-008",
    "SES-009",
    "SES-010",
    "SES-013",
    "SES-014",
    "SES-015",
    "SES-016",
    "SES-017",
    "SES-018",
    "SES-019",
    "SES-020",
    "SES-021",
    "SES-022",
    "SES-023",
    "SES-024",
    "START-001",
    "START-002",
    "START-003",
    "START-004",
    "START-005",
    "START-006",
    "XRES-001",
    "XRES-002",
    "XRES-003",
    "XRES-004",
    "XRES-005",
    "XRES-006",
    "XRES-007",
    "XRES-008",
    "XRES-009",
    "XWL-001",
    "XWL-002",
    "XWL-003",
    "XWL-004",
    "XWL-005",
    "XWL-006",
    "XWL-007",
];

/// The markdown documentation of a check, if it is catalogued.
pub fn doc(id: CheckId) -> Option<&'static str> {
    let key = id.to_string();
    DOCS.iter().find(|(k, _)| *k == key).map(|(_, text)| *text)
}

/// Every catalogued check id, sorted.
pub fn documented() -> impl Iterator<Item = CheckId> {
    DOCS.iter()
        .map(|(id, _)| id.parse().expect("docs list holds valid ids"))
}

/// The title from a doc's first line (`# ID: title`).
pub fn title(doc: &str) -> Option<&str> {
    let first = doc.lines().next()?.strip_prefix("# ")?;
    first.split_once(": ").map(|(_, title)| title)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::path::Path;

    use super::*;

    #[test]
    fn list_matches_the_docs_directory() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/checks");
        let on_disk: BTreeSet<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .filter_map(|n| n.strip_suffix(".md").map(str::to_owned))
            .collect();
        let listed: BTreeSet<String> = DOCS.iter().map(|(id, _)| (*id).to_owned()).collect();
        assert_eq!(on_disk, listed);
    }

    #[test]
    fn every_doc_has_the_standard_shape() {
        for (key, text) in DOCS {
            let id: CheckId = key.parse().unwrap();
            assert!(text.starts_with(&format!("# {id}: ")), "{key}: heading");
            assert!(title(text).is_some_and(|t| !t.is_empty()), "{key}: title");
            for section in [
                "## What it detects",
                "## How it is detected",
                "## Fix",
                "## Sources",
            ] {
                assert!(text.contains(section), "{key}: missing {section}");
            }
            assert!(
                text.contains(&format!("| Area | {} |", id.area())),
                "{key}: area"
            );
        }
    }

    #[test]
    fn status_says_implemented_exactly_for_registered_checks() {
        let registry = crate::registry();
        for id in documented() {
            let implemented = registry.get(id).is_some();
            let expected = if implemented {
                "| Status | implemented |"
            } else {
                "| Status | planned |"
            };
            assert!(doc(id).unwrap().contains(expected), "{id}: {expected}");
        }
        for check in registry.iter() {
            assert!(
                doc(check.info().id).is_some(),
                "{} has no doc",
                check.info().id
            );
        }
    }

    #[test]
    fn docs_are_sorted_and_unique() {
        let ids: Vec<CheckId> = documented().collect();
        let mut sorted = ids.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(ids, sorted);
        assert_eq!(ids.len(), 288);
    }
}
