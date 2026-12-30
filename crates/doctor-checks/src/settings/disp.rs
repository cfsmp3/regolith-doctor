//! DISP-002: DPI and scaling settings that disagree.

use doctor_core::fix::{Proposal, Repair};
use doctor_core::gvariant::Value;
use doctor_core::{CheckError, Evidence, FixClass, Session, Severity};

use super::{INTERFACE, Scaling, World, finding, merge, note};

/// Where the session records the text scaling it derived from `Xft.dpi`.
pub(crate) const RECORDED: &str = ".local/state/regolith/xft-dpi-text-scaling-factor";

/// The recorded text scaling factor of a home: the record file's path,
/// and its number when the file holds one (finite).
pub(crate) fn recorded_factor(
    cx: &doctor_core::Context,
    home: &str,
) -> Result<(String, Option<f64>), CheckError> {
    let path = format!("{home}/{RECORDED}");
    let recorded = cx
        .fs
        .read_to_string(&path)?
        .and_then(|text| text.trim().parse::<f64>().ok())
        .filter(|v| v.is_finite());
    Ok((path, recorded))
}

/// Whether a factor and the recorded one disagree, beyond the tolerance.
pub(crate) fn disagrees(value: f64, recorded: f64) -> bool {
    (value - recorded).powi(2) >= 1e-12
}

/// mutter's experimental-features key, read from the user's database as
/// it stands (mutter's schema need not be installed).
const MUTTER_FEATURES: &str = "/org/gnome/mutter/experimental-features";

/// The experimental features that turn on mutter's fractional scaling.
const FRACTIONAL: [&str; 2] = ["x11-randr-fractional-scaling", "scale-monitor-framebuffer"];

fn report(
    severity: Severity,
    session: Session,
    message: String,
    evidence: Vec<Evidence>,
) -> Proposal {
    Proposal {
        finding: finding(
            Scaling::ID,
            severity,
            FixClass::ReportOnly,
            &[session],
            message,
            evidence,
            "Nothing to change automatically: use one consistent scaling setting.".into(),
        ),
        repair: Repair::None,
    }
}

pub(super) fn evaluate(world: &mut World<'_>) -> Result<Vec<Proposal>, CheckError> {
    let (Some(home), Some(user_db)) = (world.home.clone(), world.user_db().map(str::to_owned))
    else {
        return Ok(Vec::new());
    };
    let mut proposals = Vec::new();
    let (recorded_path, recorded) = recorded_factor(world.cx, &home)?;
    for key_name in ["text-scaling-factor", "scaling-factor"] {
        let Some((schema, key)) = world.key(INTERFACE, key_name) else {
            continue;
        };
        let path = schema.path.as_deref().unwrap_or("/");
        let user = world.settings.user_value(&format!("{path}{key_name}"));
        for session in world.installed() {
            let resolved = world.resolve(schema, key, session);
            if key_name == "text-scaling-factor" {
                if let (Some(recorded), true, Some(value)) = (
                    recorded,
                    World::from_user(&resolved),
                    resolved.value.as_f64(),
                ) {
                    if disagrees(value, recorded) {
                        proposals.push(report(
                            Severity::Warning,
                            session.session,
                            format!(
                                "text-scaling-factor is {} in the user's settings but the session recorded {recorded} from Xft.dpi; as long as Xft.dpi stays set, the next login sets it back",
                                resolved.value.print()
                            ),
                            vec![
                                Evidence::file(&user_db).with_note(note(INTERFACE, key_name, &resolved.value)),
                                Evidence::file(&recorded_path).with_note(recorded.to_string()),
                            ],
                        ));
                    }
                }
            }
            let Some(value) = &user else {
                continue;
            };
            let evidence =
                vec![Evidence::file(&user_db).with_note(note(INTERFACE, key_name, value))];
            match key.accept(value) {
                Err(rejection) => proposals.push(report(
                    Severity::Warning,
                    session.session,
                    format!(
                        "the user's value {} for {INTERFACE} {key_name} is ignored: it is not a valid value for the key ({})",
                        value.print(),
                        rejection.as_str()
                    ),
                    evidence,
                )),
                Ok(Value::Uint32(n)) if key_name == "scaling-factor" && n != 0 && session.session == Session::Sway => {
                    proposals.push(report(
                        Severity::Info,
                        session.session,
                        format!("the user's settings set scaling-factor to {n}, which nothing reads in the sway session; sway scales outputs itself"),
                        evidence,
                    ));
                }
                Ok(_) => {}
            }
        }
    }
    // GNOME's fractional scaling is mutter's: neither i3 nor sway reads it.
    if let Some(features) = world.settings.user_value(MUTTER_FEATURES) {
        let on: Vec<&str> = match &features {
            Value::Array(_, items) => items
                .iter()
                .filter_map(Value::as_str)
                .filter(|f| FRACTIONAL.contains(f))
                .collect(),
            _ => Vec::new(),
        };
        if !on.is_empty() {
            let list = on.join(", ");
            for session in world.installed() {
                let instead = match session.session {
                    Session::Sway => {
                        "sway scales each output itself (`output <name> scale <factor>`)"
                    }
                    _ => {
                        "i3 scales with Xft.dpi in ~/.config/regolith3/Xresources, or text-scaling-factor"
                    }
                };
                proposals.push(report(
                    Severity::Info,
                    session.session,
                    format!(
                        "the user's settings turn on mutter's fractional scaling ({list}), which nothing reads in the {} session: it does not run mutter; {instead}",
                        session.session
                    ),
                    vec![Evidence::file(&user_db).with_note(format!(
                        "org.gnome.mutter experimental-features {}",
                        features.print()
                    ))],
                ));
            }
        }
    }
    Ok(merge(proposals))
}
