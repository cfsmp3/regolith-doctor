use std::collections::HashSet;

use doctor_core::{CheckError, Evidence, Finding, Session, Severity};

use super::{
    Facts, IGNORE, Key, NEVER, OPEN, OPEN_FOLDER, Origin, Preferences, SCHEMA, START_APP, finding,
    is_true, setting_evidence, values,
};

const SWAYNAG: &str = "/usr/bin/swaynag";

pub(super) fn check(facts: &Facts, selected: Option<Session>) -> Result<Vec<Finding>, CheckError> {
    if !facts.automount_capable
        || (selected == Some(Session::I3) && !facts.scopes().contains(&Session::I3))
    {
        return Ok(Vec::new());
    }
    let Some(sway) = facts.selected(Some(Session::Sway)).next() else {
        return Ok(Vec::new());
    };
    let can_ask = !facts.ask_capable || facts.inputs.fs.exists(SWAYNAG)?;
    Ok(compare(
        &sway.preferences,
        facts.ask_capable,
        can_ask,
        &facts.scopes(),
    ))
}

fn compare(
    preferences: &Preferences,
    ask_capable: bool,
    swaynag: bool,
    sessions: &[Session],
) -> Vec<Finding> {
    let never = is_true(preferences.never.as_ref());
    if ask_capable {
        return if never || swaynag {
            Vec::new()
        } else {
            vec![finding(
                2,
                "never-asks",
                Severity::Info,
                sessions,
                "powerd cannot show the removable media prompt without swaynag",
                [Evidence::file(SWAYNAG).with_note("swaynag is absent")],
            )]
        };
    }
    let open = is_true(preferences.open.as_ref());
    if never {
        let changed_origin = [(NEVER, &preferences.never), (OPEN, &preferences.open)]
            .into_iter()
            .filter_map(|(name, key)| key.as_ref().map(|key| (name, key)))
            .filter(|(_, key)| !matches!(key.effective.origin, Origin::Default { .. }))
            .map(|(name, key)| setting_evidence(&key.effective, SCHEMA, name))
            .collect::<Vec<_>>();
        return if open && !changed_origin.is_empty() {
            vec![finding(
                2,
                "never-ignored",
                Severity::Warning,
                sessions,
                "sway opens a folder even with autorun disabled",
                changed_origin,
            )]
        } else {
            Vec::new()
        };
    }

    let lists = [
        (START_APP, &preferences.start),
        (IGNORE, &preferences.ignore),
        (OPEN_FOLDER, &preferences.folder),
    ];
    let folder: HashSet<_> = values(preferences.folder.as_ref()).collect();
    let mut named = HashSet::new();
    let evidence: Vec<_> = lists[..2]
        .iter()
        .filter_map(|(name, key)| {
            let key = key.as_ref()?;
            let types: Vec<_> = values(Some(key))
                .filter(|kind| !folder.contains(kind) && named.insert(*kind))
                .collect();
            if types.is_empty() {
                return None;
            }
            let mut evidence = setting_evidence(&key.effective, SCHEMA, name);
            evidence.note = Some(format!("{name}: {}", types.join(", ")));
            Some(evidence)
        })
        .collect();
    let mut findings = Vec::new();
    if !evidence.is_empty() {
        findings.push(finding(
            2,
            "types-ignored",
            Severity::Info,
            sessions,
            "sway ignores content-specific application and ignore rules",
            evidence,
        ));
    }
    let changed: Vec<_> = lists
        .into_iter()
        .filter_map(|(name, key)| {
            key.as_ref()
                .filter(|key| Key::changed(key))
                .map(|key| setting_evidence(&key.effective, SCHEMA, name))
        })
        .collect();
    if !changed.is_empty() {
        findings.push(finding(
            2,
            "never-asks",
            Severity::Info,
            sessions,
            "sway does not ask what to do with media outside the configured lists",
            changed,
        ));
    }
    findings
}

#[cfg(test)]
mod tests {
    use super::*;
    use doctor_core::gsettings::Resolved;
    use doctor_core::gvariant::{Type, Value};

    fn key(value: Value, default: Value, origin: Origin) -> Key {
        Key {
            effective: Resolved {
                value,
                origin,
                ignored: Vec::new(),
                locked: false,
            },
            default,
        }
    }

    fn boolean(value: bool, origin: Origin) -> Key {
        key(Value::Bool(value), Value::Bool(true), origin)
    }

    fn array(items: &[&str]) -> Value {
        Value::Array(
            Type::parse("as").unwrap(),
            items
                .iter()
                .map(|item| Value::String((*item).to_owned()))
                .collect(),
        )
    }

    #[test]
    fn stock_defaults_are_quiet_and_a_db_value_counts_even_if_it_equals_the_default() {
        let mut preferences = Preferences {
            automount: true,
            open: Some(boolean(
                true,
                Origin::Default {
                    path: "/schema".into(),
                    line: 3,
                },
            )),
            never: None,
            start: None,
            ignore: None,
            folder: None,
        };
        assert!(compare(&preferences, false, false, &[Session::Sway]).is_empty());
        preferences.never = Some(boolean(true, Origin::User { path: "/db".into() }));
        let findings = compare(&preferences, false, false, &[Session::Sway]);
        assert_eq!(
            findings[0].evidence[0].note.as_deref(),
            Some("never-ignored")
        );
        assert_eq!(findings[0].evidence[1].path.as_deref(), Some("/db"));
        assert!(compare(&preferences, true, false, &[Session::Sway]).is_empty());
    }

    #[test]
    fn list_order_and_both_ask_modes() {
        let origin = Origin::User { path: "/db".into() };
        let preferences = Preferences {
            automount: true,
            open: None,
            never: Some(boolean(false, origin.clone())),
            start: Some(key(
                array(&["first", "folder", "second"]),
                array(&["first"]),
                origin.clone(),
            )),
            ignore: Some(key(array(&["last", "folder"]), array(&[]), origin.clone())),
            folder: Some(key(array(&["folder"]), array(&[]), origin)),
        };
        let findings = compare(&preferences, false, false, &[Session::Sway]);
        assert_eq!(findings.len(), 2);
        assert_eq!(
            findings[0].evidence[0].note.as_deref(),
            Some("types-ignored")
        );
        assert_eq!(
            findings[0].evidence[1].note.as_deref(),
            Some("autorun-x-content-start-app: first, second")
        );
        assert_eq!(
            findings[0].evidence[2].note.as_deref(),
            Some("autorun-x-content-ignore: last")
        );
        assert_eq!(findings[1].evidence[0].note.as_deref(), Some("never-asks"));
        assert!(compare(&preferences, true, true, &[Session::Sway]).is_empty());
        let findings = compare(&preferences, true, false, &[Session::Sway]);
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].evidence[0].note.as_deref(), Some("never-asks"));
    }
}
