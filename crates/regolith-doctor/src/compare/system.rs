//! The `system` area: distribution release, Regolith series and the
//! installed Regolith sessions.

use doctor_core::registry::installed_sessions;
use doctor_core::{Context, Session, os_release};
use serde_json::{Value, json};

use super::change::{Change, CompareArea};

/// What one side says about the system.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct System {
    /// os-release `ID` and `VERSION_ID`, as `ubuntu 26.04`.
    distribution: Option<String>,
    /// os-release `VERSION_CODENAME`.
    codename: Option<String>,
    /// The Regolith series of `/etc/regolith/version`, as `3.5`.
    regolith: Option<String>,
    /// The installed Regolith sessions, by their session files.
    pub sessions: Vec<Session>,
}

/// Reads the system facts of one side.
pub fn read(cx: &Context) -> Result<System, String> {
    let os = os_release::read(&cx.fs).map_err(|e| e.to_string())?;
    let distribution = os.as_ref().map(|os| match os.non_empty("VERSION_ID") {
        Some(version) => format!("{} {version}", os.id()),
        None => os.id(),
    });
    let codename = os
        .as_ref()
        .and_then(|os| os.non_empty("VERSION_CODENAME"))
        .map(str::to_owned);
    let regolith = doctor_checks::apt::installed_series(cx)
        .map_err(|e| e.to_string())?
        .map(|(major, minor)| format!("{major}.{minor}"));
    Ok(System {
        distribution,
        codename,
        regolith,
        sessions: installed_sessions(&cx.fs),
    })
}

fn text(value: Option<&str>) -> Value {
    value.map_or(Value::Null, |v| json!(v))
}

fn scalar(key: &str, before: Option<&str>, after: Option<&str>) -> Option<Change> {
    let kind = match (before, after) {
        (None, Some(_)) => "added",
        (Some(_), None) => "removed",
        (Some(a), Some(b)) if a != b => "changed",
        _ => return None,
    };
    Some(Change::new(
        CompareArea::System,
        kind,
        key,
        text(before),
        text(after),
    ))
}

/// The changes between two sides' system facts.
pub fn diff(before: &System, after: &System) -> Vec<Change> {
    let mut changes: Vec<Change> = [
        (
            "distribution",
            before.distribution.as_deref(),
            after.distribution.as_deref(),
        ),
        (
            "codename",
            before.codename.as_deref(),
            after.codename.as_deref(),
        ),
        (
            "regolith",
            before.regolith.as_deref(),
            after.regolith.as_deref(),
        ),
    ]
    .into_iter()
    .filter_map(|(key, a, b)| scalar(key, a, b))
    .collect();
    for session in [Session::I3, Session::Sway] {
        let name = session.to_string();
        let (a, b) = (
            before.sessions.contains(&session),
            after.sessions.contains(&session),
        );
        let (a, b) = (a.then_some(name.as_str()), b.then_some(name.as_str()));
        if let Some(change) = scalar("session", a, b) {
            changes.push(change.in_session(session));
        }
    }
    changes
}

#[cfg(test)]
mod tests {
    use super::*;

    fn system(release: &str, series: Option<&str>, sessions: &[Session]) -> System {
        System {
            distribution: Some(format!("ubuntu {release}")),
            codename: None,
            regolith: series.map(str::to_owned),
            sessions: sessions.to_vec(),
        }
    }

    #[test]
    fn values_and_sessions_installed_on_one_side() {
        let a = system("24.04", Some("3.4"), &[Session::I3, Session::Sway]);
        let b = system("26.04", None, &[Session::I3]);
        let got: Vec<(&str, String, Option<Session>, Value, Value)> = diff(&a, &b)
            .into_iter()
            .map(|c| (c.kind, c.key, c.session, c.before, c.after))
            .collect();
        assert_eq!(
            got,
            [
                (
                    "changed",
                    "distribution".to_owned(),
                    None,
                    json!("ubuntu 24.04"),
                    json!("ubuntu 26.04")
                ),
                (
                    "removed",
                    "regolith".to_owned(),
                    None,
                    json!("3.4"),
                    Value::Null
                ),
                (
                    "removed",
                    "session".to_owned(),
                    Some(Session::Sway),
                    json!("sway"),
                    Value::Null
                ),
            ]
        );
        assert!(diff(&a, &a).is_empty());
    }
}
