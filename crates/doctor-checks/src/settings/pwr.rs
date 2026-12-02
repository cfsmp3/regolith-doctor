//! PWR-002: idle and power settings that are ignored.

use doctor_core::fix::{Proposal, Repair};
use doctor_core::gsettings::{Key, Schema};
use doctor_core::gvariant::Value;
use doctor_core::{CheckError, Evidence, FixClass, Severity};

use super::{
    IgnoredPower, POWER, SCREENSAVER, SESSION, Setting, World, finding, merge, note,
    origin_evidence, session_name,
};

/// The power settings whose schema is installed: every key of the power
/// plugin, `idle-delay`, and the screensaver's `lock-enabled` and
/// `lock-delay`.
fn power_keys<'w>(world: &'w World<'_>) -> Vec<(&'w Schema, &'w Key)> {
    let mut keys: Vec<(&Schema, &Key)> = Vec::new();
    if let Some(schema) = world.settings.schema(POWER).filter(|s| s.path.is_some()) {
        keys.extend(schema.keys.values().map(|k| (schema, k)));
    }
    for (schema, key) in [
        (SESSION, "idle-delay"),
        (SCREENSAVER, "lock-enabled"),
        (SCREENSAVER, "lock-delay"),
    ] {
        keys.extend(world.key(schema, key));
    }
    keys
}

fn report(
    severity: Severity,
    session: doctor_core::Session,
    message: String,
    evidence: Vec<Evidence>,
) -> Proposal {
    Proposal {
        finding: finding(
            IgnoredPower::ID,
            severity,
            FixClass::ReportOnly,
            &[session],
            message,
            evidence,
            "Nothing to change automatically: the message says which setting takes effect.".into(),
        ),
        repair: Repair::None,
    }
}

pub(super) fn evaluate(world: &mut World<'_>) -> Result<Vec<Proposal>, CheckError> {
    if power_keys(world).is_empty() || world.installed().next().is_none() {
        return Ok(Vec::new());
    }
    let packages = world.packages()?.clone();
    let world = &*world;
    let keys = power_keys(world);
    let user_db = world.user_db().map(str::to_owned);
    let mut proposals = Vec::new();
    for session in world.installed() {
        let consumed = Setting::Power.consumed(session, &packages);
        if consumed {
            if let (Some((s1, idle)), Some((s2, lock))) = (
                world.key(SESSION, "idle-delay"),
                world.key(SCREENSAVER, "lock-enabled"),
            ) {
                let idle_value = world.resolve(s1, idle, session);
                let lock_value = world.resolve(s2, lock, session);
                if idle_value.value == Value::Uint32(0) && lock_value.value == Value::Bool(true) {
                    proposals.push(report(
                        Severity::Info,
                        session.session,
                        "idle-delay is 0 while lock-enabled is true: the screen never blanks, so it never locks on idle".into(),
                        vec![
                            origin_evidence(&idle_value.origin, note(SESSION, "idle-delay", &idle_value.value)),
                            origin_evidence(&lock_value.origin, note(SCREENSAVER, "lock-enabled", &lock_value.value)),
                        ],
                    ));
                }
            }
        }
        let Some(user_db) = &user_db else {
            continue;
        };
        for &(schema, key) in &keys {
            let path = schema.path.as_deref().unwrap_or("/");
            let Some(value) = world.settings.user_value(&format!("{path}{}", key.name)) else {
                continue;
            };
            let evidence =
                vec![Evidence::file(user_db).with_note(note(&schema.id, &key.name, &value))];
            if !consumed {
                let reader = match session.session {
                    doctor_core::Session::I3 => {
                        "gnome-settings-daemon's power plugin is not part of the session"
                    }
                    _ => "regolith-powerd is not installed",
                };
                proposals.push(report(
                    Severity::Info,
                    session.session,
                    format!(
                        "the user's settings set {} {}, which nothing reads in the {} session: {reader}",
                        schema.id,
                        key.name,
                        session_name(session.session)
                    ),
                    evidence,
                ));
            } else if let Err(rejection) = key.accept(&value) {
                proposals.push(report(
                    Severity::Warning,
                    session.session,
                    format!(
                        "the user's value {} for {} {} is ignored: it is not a valid value for the key ({})",
                        value.print(),
                        schema.id,
                        key.name,
                        rejection.as_str()
                    ),
                    evidence,
                ));
            }
        }
    }
    Ok(merge(proposals))
}
