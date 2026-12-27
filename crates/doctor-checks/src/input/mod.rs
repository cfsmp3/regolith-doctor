//! Pointer and repeat settings overridden by the GNOME mirrors (INPUT-002
//! and INPUT-003), differences between sessions (INPUT-004), and inactive
//! mirrors (INPUT-005). The device checks (INPUT-006 through INPUT-009)
//! cover tablets, styli, pads, touchscreens, trackballs and mapping commands.
//!
//! Before 3.2 the sway configuration started regolith-inputd itself; the
//! user unit and the session target the sway mirror is judged by came
//! with 3.2. A builtin sway session of Regolith 3.0 or 3.1 is therefore
//! left unjudged with `needs-3.2-session` where the check asks whether the
//! sway mirror runs (INPUT-002, and INPUT-005 for sway). The i3 mirror is
//! GNOME Flashback in every release, so i3 is judged by the same rules.

pub(crate) mod devices;
pub(crate) mod gate;
mod mirror;
pub(crate) mod parse;

use std::collections::{BTreeMap, BTreeSet};

use doctor_core::fix::{Proposal, Repair};
use doctor_core::gsettings::SessionInfo;
use doctor_core::gvariant::Value;
use doctor_core::report::Skipped;
use doctor_core::session::Spec;
use doctor_core::{CheckError, FixClass, Session, Severity};

use crate::desktop::{Desktop, at, desktop_checks, finding};
use crate::settings::{fix_summary, note, origin_evidence};

use self::gate::SwayMirror;
use self::mirror::{Mirror, TOUCHPAD};
use self::parse::Request;

const BOTH: &[Session] = &[Session::I3, Session::Sway];

desktop_checks! {
    /// INPUT-002: sway settings regolith-inputd overrides.
    SwayOverrides = Input 2, Guided, &[Session::Sway], files: false, commands: true,
        "Sway input settings overridden by regolith-inputd", sway_overrides,
        unjudged: builtin_sway;
    /// INPUT-003: X11 settings GNOME Flashback overrides.
    X11Overrides = Input 3, Guided, &[Session::I3], files: false, commands: true,
        "X11 input settings overridden by GNOME Flashback", x11_overrides;
    /// INPUT-004: input settings with an effect in only one session.
    Parity = Input 4, ReportOnly, BOTH, files: false, commands: false,
        "Input setting only applies in one session", parity;
    /// INPUT-005: a session does not apply the GNOME input settings.
    MissingMirror = Input 5, Guided, BOTH, files: false, commands: true,
        "A session does not apply GNOME input settings", missing_mirror,
        unjudged: builtin_sway;
}

fn installed_session<'a>(desktop: &'a Desktop<'_>, session: Session) -> Option<&'a SessionInfo> {
    let spec = Spec::of(session)?;
    // A readable package record establishes installation, as in the session command.
    let packages = desktop.packages().ok()?;
    desktop.session(session).filter(|_| {
        packages
            .iter()
            .any(|package| package.name == spec.package && package.is_installed())
    })
}

/// Whether the session uses the builtin layout of Regolith 3.0 or 3.1:
/// its information then comes from the older session file.
fn is_builtin(info: &SessionInfo) -> bool {
    Spec::of(info.session).is_some_and(|spec| info.desktop_file != spec.session_file)
}

/// The installed sway session, unless it is builtin.
fn judged_sway<'a>(desktop: &'a Desktop<'_>) -> Option<&'a SessionInfo> {
    installed_session(desktop, Session::Sway).filter(|info| !is_builtin(info))
}

/// An installed builtin sway session, which INPUT-002 and INPUT-005 leave
/// unjudged.
pub(crate) fn builtin_sway(desktop: &Desktop<'_>) -> Vec<(Session, &'static str)> {
    installed_session(desktop, Session::Sway)
        .filter(|info| is_builtin(info))
        .map(|_| vec![(Session::Sway, Skipped::NEEDS_32_SESSION)])
        .unwrap_or_default()
}

fn sway_overrides(desktop: &mut Desktop<'_>) -> Result<Vec<Proposal>, CheckError> {
    let Some(session) = judged_sway(desktop).cloned() else {
        return Ok(Vec::new());
    };
    if !matches!(gate::sway(desktop)?, SwayMirror::Active) {
        return Ok(Vec::new());
    }
    let requests = desktop
        .wm(Session::Sway)?
        .pointer_inputs
        .iter()
        .filter(|input| input.place.user)
        .filter_map(parse::sway)
        .collect();
    let mirror = Mirror {
        settings: desktop.settings()?,
        session: &session,
    };
    Ok(overrides(&mirror, requests))
}

fn x11_overrides(desktop: &mut Desktop<'_>) -> Result<Vec<Proposal>, CheckError> {
    let Some(session) = installed_session(desktop, Session::I3).cloned() else {
        return Ok(Vec::new());
    };
    let fs = &desktop.cx.fs;
    if !flashback_runs(desktop, &session)? {
        return Ok(Vec::new());
    }
    let mut requests = parse::xorg(fs)?;
    let home = desktop.home.clone();
    requests.extend(parse::xinput_requests(
        desktop.wm(Session::I3)?,
        fs,
        home.as_deref(),
    )?);
    let mirror = Mirror {
        settings: desktop.settings()?,
        session: &session,
    };
    Ok(overrides(&mirror, requests))
}

fn flashback_runs(desktop: &mut Desktop<'_>, session: &SessionInfo) -> Result<bool, CheckError> {
    Ok(session.requires("gnome-flashback")
        && gate::flashback_setting(desktop.settings()?, session)
            .is_some_and(|setting| setting.value == Value::Bool(true)))
}

fn overrides(mirror: &Mirror<'_>, requests: Vec<Request>) -> Vec<Proposal> {
    let (id, name) = match mirror.session.session {
        Session::Sway => (SwayOverrides::ID, "regolith-inputd"),
        _ => (X11Overrides::ID, "GNOME Flashback"),
    };
    let mut by_line = BTreeMap::<_, Vec<_>>::new();
    for request in requests {
        by_line
            .entry((request.place.path.clone(), request.place.line))
            .or_default()
            .push(request);
    }
    let mut findings = Vec::new();
    for ((path, line), requests) in by_line {
        let mut messages = Vec::new();
        let mut evidence = Vec::new();
        let mut changes = Vec::new();
        for request in requests {
            let mut losses = Vec::new();
            for &device in request.devices {
                let Some((effective, keys)) = mirror.effective(device, request.property) else {
                    continue;
                };
                if request.value == effective {
                    continue;
                }
                losses.push(format!("{effective} on {}", device.name()));
                evidence.extend(keys.iter().map(|setting| setting.evidence()));
                changes.push((device, request.property, request.value));
            }
            if !losses.is_empty() {
                messages.push(format!(
                    "{} {} is overridden by {name}, which applies {}",
                    request.name,
                    request.raw,
                    losses.join(", ")
                ));
            }
        }
        if messages.is_empty() {
            continue;
        }
        let message = messages.join("; ");
        evidence.insert(0, at(&path, Some(line), &message));
        let repair = mirror.repair(&changes);
        findings.push(Proposal {
            finding: finding(id, Severity::Warning, FixClass::Guided, &[mirror.session.session],
                message, evidence, fix_summary(&repair,
                    "Use GNOME settings for the mirrored property. This line's value has no exact GNOME setting.")),
            repair,
        });
    }
    findings
}

fn parity(desktop: &mut Desktop<'_>) -> Result<Vec<Proposal>, CheckError> {
    if installed_session(desktop, Session::I3).is_none() {
        return Ok(Vec::new());
    }
    let Some(session) = installed_session(desktop, Session::Sway).cloned() else {
        return Ok(Vec::new());
    };
    let mut findings = Vec::new();
    let mut seen = BTreeSet::new();
    for (place, program, args) in parse::user_commands(desktop.wm(Session::Sway)?) {
        let Some((command, advice)) = parse::parity_advice(&program, &args) else {
            continue;
        };
        let evidence = at(
            &place.path,
            Some(place.line),
            format!("This line runs {command}"),
        );
        if seen.insert((place.path, place.line)) {
            findings.push(Proposal {
                finding: finding(Parity::ID, Severity::Warning, FixClass::ReportOnly, &[Session::Sway],
                     format!("{command} does not change the real input devices in sway; it only reaches Xwayland"),
                     vec![evidence], format!("Use {advice} to configure the setting for both sessions.")),
                repair: Repair::None,
            });
        }
    }
    if !is_builtin(&session) && matches!(gate::sway(desktop)?, SwayMirror::Active) {
        let settings = desktop.settings()?;
        for name in [
            "tap-and-drag",
            "tap-and-drag-lock",
            "middle-click-emulation",
        ] {
            let Some((schema, key)) = settings.key(TOUCHPAD, name) else {
                continue;
            };
            let Some(path) = schema.path.as_deref() else {
                continue;
            };
            let resolved = settings.resolve(schema, path, key, &session.desktops);
            if key.default == resolved.value {
                continue;
            }
            let mut entry = note(TOUCHPAD, name, &resolved.value);
            if resolved.locked {
                entry.push_str(" (locked)");
            }
            findings.push(Proposal {
                finding: finding(
                    Parity::ID,
                    Severity::Info,
                    FixClass::ReportOnly,
                    &[Session::I3],
                    format!("The touchpad's {name} takes effect in sway, but has no effect in i3"),
                    vec![origin_evidence(&resolved.origin, entry)],
                    "GNOME Flashback does not mirror this key in i3.",
                ),
                repair: Repair::None,
            });
        }
    }
    Ok(findings)
}

fn missing_mirror(desktop: &mut Desktop<'_>) -> Result<Vec<Proposal>, CheckError> {
    let mut findings = Vec::new();
    if judged_sway(desktop).is_some() {
        if let SwayMirror::Unavailable(problem) = gate::sway(desktop)? {
            findings.push(problem);
        }
    }
    if let Some(session) = installed_session(desktop, Session::I3).cloned() {
        findings.extend(gate::i3(&desktop.cx.fs, desktop.settings()?, &session)?);
    }
    Ok(findings)
}
